/*
 * THE RUNS A PLAN COUNTS, READ FROM POSTGRES (#12482).
 *
 * A plan allows so many workflow runs in any 30 days (WorkflowPlan: Growth
 * 500, Scale 2,000), counted from the project's run log
 * (QueueWorkflow.getMonthlyWorkflowRunCount). A run refused for the plan,
 * and a schedule that could not be set, write a row of that log too, and
 * both used to be counted as runs. A project at its limit whose webhooks
 * kept firing added a row for each refusal, so it stayed at its limit for
 * as long as they kept firing - not until 30 days after its last run.
 *
 * Here the rows are real, in Postgres, written by QueueWorkflow as each
 * attempt is made, and the count is the one QueueWorkflow reads:
 *
 *   - a project at its limit is refused, and its refusals leave the count
 *     where it was;
 *   - once its runs are more than 30 days old it runs again, however many
 *     attempts were refused since;
 *   - a schedule whose cron does not resolve is said as Not Scheduled, and
 *     is not counted;
 *   - every run counts, however it ended, a test run too; none older than
 *     30 days does, nor another project's;
 *   - a schedule's firing asks the plan too (#12521): at the limit it does
 *     not run, its row says why in a refused webhook run's words, and it is
 *     not counted; once the project's runs are more than 30 days old, its
 *     next firing runs, and is counted.
 *
 * Valkey is left out (Redis is not connected), so every count is read from
 * Postgres. WorkflowRunQuotaValkey holds the count kept in Valkey to it.
 *
 * Opt in with RUN_POSTGRES_WORKFLOW_RUN_QUOTA_TESTS=true against a Postgres
 * migrated to the current head - the Postgres Schema Drift workflow's
 * database right after its drift check
 * (.github/workflows/postgres-schema-drift.yaml runs it). The tables'
 * STRUCTURE is cloned into a unique schema (search_path holds only that
 * schema), dropped afterwards. Credentials from DATABASE_USERNAME /
 * DATABASE_PASSWORD, database from WORKFLOW_RUN_QUOTA_TEST_DATABASE_NAME or
 * DATABASE_NAME, endpoint from WORKFLOW_RUN_QUOTA_TEST_DATABASE_HOST /
 * _PORT (default localhost:5400, Scripts/Dev/docker-compose.dev.yml).
 */

import QueueWorkflow from "../../../FeatureSet/Workflow/Services/QueueWorkflow";
import RunWorkflow from "../../../FeatureSet/Workflow/Services/RunWorkflow";
import Entities from "Common/Models/DatabaseModels/Index";
import Workflow from "Common/Models/DatabaseModels/Workflow";
import PostgresAppInstance from "Common/Server/Infrastructure/PostgresDatabase";
import Queue from "Common/Server/Infrastructure/Queue";
import Redis from "Common/Server/Infrastructure/Redis";
import ProjectService from "Common/Server/Services/ProjectService";
import WorkflowService from "Common/Server/Services/WorkflowService";
import WorkflowVariableService from "Common/Server/Services/WorkflowVariableService";
import Components from "Common/Server/Types/Workflow/Components/Index";
import ComponentCode, {
  RunReturnType,
} from "Common/Server/Types/Workflow/ComponentCode";
import logger from "Common/Server/Utils/Logger";
import { PlanType } from "Common/Types/Billing/SubscriptionPlan";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import ComponentMetadata, {
  ComponentType,
  NodeDataProp,
  NodeType,
} from "Common/Types/Workflow/Component";
import WorkflowPlan from "Common/Types/Workflow/WorkflowPlan";
import WorkflowStatus from "Common/Types/Workflow/WorkflowStatus";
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
  process.env["RUN_POSTGRES_WORKFLOW_RUN_QUOTA_TESTS"] === "true"
    ? describe
    : describe.skip;

// A statement that waits on a lock fails instead of hanging the suite.
const LOCK_TIMEOUT_MS: number = 5000;

const TABLES: ReadonlyArray<string> = ["WorkflowLog", "GlobalConfig"];

const DASHES: RegExp = /-/g;

const GROWTH_LIMIT: number = WorkflowPlan.Growth;

// "2026-12-03 10:00:01: <line>", as every run log line is stamped.
const STAMPED_LINE: RegExp = /^.+?: (.*)$/;

// A trigger that counts its runs: the first step of a schedule's firing.
const TRIGGER_ID: string = "WorkflowRunQuotaPostgresTrigger";

const TRIGGER_METADATA: ComponentMetadata = {
  id: TRIGGER_ID,
  title: "Run quota trigger",
  category: "Test",
  description: "A schedule's firing",
  iconProp: IconProp.Workflow,
  componentType: ComponentType.Trigger,
  arguments: [],
  returnValues: [],
  inPorts: [],
  outPorts: [],
};

const TRIGGER_NODE: NodeDataProp = {
  error: "",
  id: "quota-postgres-trigger-1",
  internalId: "quota-postgres-trigger-1-internal",
  nodeType: NodeType.Node,
  metadata: TRIGGER_METADATA,
  metadataId: TRIGGER_ID,
  arguments: {},
  returnValues: {},
  componentType: ComponentType.Trigger,
};

const registry: Record<string, ComponentCode | undefined> =
  Components as unknown as Record<string, ComponentCode | undefined>;

interface Attempted {
  queued: number;
}

describePostgres("the runs a plan counts, read from Postgres", () => {
  const schema: string = `workflow_run_quota_${ObjectID.generate()
    .toString()
    .replace(DASHES, "")}`;

  let database: DataSource;

  // The project and workflow of the test that is running.
  let projectId: ObjectID = ObjectID.generate();
  let workflowId: ObjectID = ObjectID.generate();

  let addJob: ReturnType<typeof jest.spyOn>;

  // How often the workflow's trigger ran: its runs, not its refusals.
  let fired: number = 0;

  /*
   * `count` rows of the project's run log, `daysAgo` days old (a second
   * apart), written as the runner and QueueWorkflow write them.
   */
  async function addRows(data: {
    status: WorkflowStatus;
    count: number;
    daysAgo: number;
    isTestRun?: boolean | undefined;
    projectId?: ObjectID | undefined;
  }): Promise<void> {
    await database.query(
      `INSERT INTO "${schema}"."WorkflowLog"
         ("_id", "projectId", "workflowId", "workflowStatus", "logs", "isTestRun", "canRunAgain", "createdAt", "updatedAt", "version")
       SELECT gen_random_uuid(), $1, $2, $3, '', $4, false,
              now() - make_interval(days => $5::int) - make_interval(secs => g),
              now(), 1
       FROM generate_series(1, $6::int) AS g`,
      [
        (data.projectId || projectId).toString(),
        workflowId.toString(),
        data.status,
        data.isTestRun === true,
        data.daysAgo,
        data.count,
      ],
    );
  }

  // The project's rows by status, as Postgres has them.
  async function rowsByStatus(): Promise<Record<string, number>> {
    const rows: Array<{ workflowStatus: string; rows: string }> =
      await database.query(
        `SELECT "workflowStatus", count(*) AS "rows" FROM "${schema}"."WorkflowLog"
         WHERE "projectId" = $1 GROUP BY "workflowStatus"`,
        [projectId.toString()],
      );

    const byStatus: Record<string, number> = {};

    for (const row of rows) {
      byStatus[row.workflowStatus] = Number(row.rows);
    }

    return byStatus;
  }

  async function counted(): Promise<number> {
    return (
      await QueueWorkflow.getMonthlyWorkflowRunCount(projectId)
    ).toNumber();
  }

  // A run asked for, as a webhook or the Run button asks.
  async function attempt(times: number = 1): Promise<Attempted> {
    const before: number = addJob.mock.calls.length;

    for (let i: number = 0; i < times; i++) {
      await QueueWorkflow.addWorkflowToQueue({
        workflowId: workflowId,
        returnValues: {},
      });
    }

    return { queued: addJob.mock.calls.length - before };
  }

  // A firing of the workflow's schedule, as the queue's worker hands it: no run log yet.
  async function scheduleFires(): Promise<void> {
    const runner: RunWorkflow = new RunWorkflow();

    jest.spyOn(runner, "makeRunStack").mockResolvedValue({
      startWithComponentId: TRIGGER_NODE.id,
      stack: { [TRIGGER_NODE.id]: { node: TRIGGER_NODE, outPorts: {} } },
    });
    jest.spyOn(runner, "getVariables").mockResolvedValue({
      storageMap: {
        local: { variables: {}, components: {} },
        global: { variables: {} },
      },
      variables: [],
    });

    await runner.runWorkflow({
      arguments: {},
      workflowId: workflowId,
      workflowLogId: null,
      timeout: 5_000,
    });
  }

  // The logs of the project's rows of `status`, oldest first, without their time stamps.
  async function logsOf(status: WorkflowStatus): Promise<Array<string>> {
    const rows: Array<{ logs: string }> = await database.query(
      `SELECT "logs" FROM "${schema}"."WorkflowLog"
       WHERE "projectId" = $1 AND "workflowStatus" = $2 ORDER BY "createdAt"`,
      [projectId.toString(), status],
    );

    return rows.map((row: { logs: string }): string => {
      return row.logs.match(STAMPED_LINE)?.[1] ?? row.logs;
    });
  }

  beforeAll(async () => {
    database = new DataSource({
      type: "postgres",
      host: process.env["WORKFLOW_RUN_QUOTA_TEST_DATABASE_HOST"] || "localhost",
      port: Number(
        process.env["WORKFLOW_RUN_QUOTA_TEST_DATABASE_PORT"] || "5400",
      ),
      username: process.env["DATABASE_USERNAME"] || "postgres",
      password: process.env["DATABASE_PASSWORD"] || "password",
      database:
        process.env["WORKFLOW_RUN_QUOTA_TEST_DATABASE_NAME"] ||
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

  beforeEach(() => {
    projectId = ObjectID.generate();
    workflowId = ObjectID.generate();
    fired = 0;

    registry[TRIGGER_ID] = {
      run: async (): Promise<RunReturnType> => {
        fired++;
        return { returnValues: {}, executePort: undefined };
      },
    } as unknown as ComponentCode;

    for (const level of ["debug", "info", "warn", "error"] as const) {
      jest.spyOn(logger, level).mockImplementation(() => {
        return undefined as never;
      });
    }

    jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
    jest.spyOn(PostgresAppInstance, "getDataSource").mockReturnValue(database);

    // Every count read from Postgres: none kept in Valkey.
    jest.spyOn(Redis, "isConnected").mockReturnValue(false);

    addJob = jest.spyOn(Queue, "addJob").mockResolvedValue({} as never);

    // A workflow that is on, of a project on the Growth plan.
    jest
      .spyOn(WorkflowService, "findOneById")
      .mockImplementation(async (): Promise<Workflow> => {
        const workflow: Workflow = new Workflow();
        workflow._id = workflowId.toString();
        workflow.id = workflowId;
        workflow.isEnabled = true;
        workflow.projectId = projectId;
        workflow.name = "Nightly export";
        workflow.graph = { nodes: [], edges: [] };
        return workflow;
      });

    jest.spyOn(ProjectService, "getCurrentPlan").mockResolvedValue({
      plan: PlanType.Growth,
      isSubscriptionUnpaid: false,
    } as never);
    jest.spyOn(ProjectService, "isProjectBlocked").mockResolvedValue(false);

    jest
      .spyOn(WorkflowVariableService, "findBy")
      .mockResolvedValue([] as never);
  });

  afterEach(() => {
    delete registry[TRIGGER_ID];
    jest.restoreAllMocks();
  });

  test("a project at its limit is refused, and its refusals leave the count where it was", async () => {
    await addRows({
      status: WorkflowStatus.Success,
      count: GROWTH_LIMIT,
      daysAgo: 10,
    });

    expect(await counted()).toBe(GROWTH_LIMIT);

    expect(await attempt(3)).toEqual({ queued: 0 });

    expect(await rowsByStatus()).toEqual({
      [WorkflowStatus.Success]: GROWTH_LIMIT,
      [WorkflowStatus.WorkflowCountExceeded]: 3,
    });
    expect(await counted()).toBe(GROWTH_LIMIT);
  });

  test("once its runs are more than 30 days old it runs again, however many attempts were refused since", async () => {
    // Its last runs, 31 days ago; then 600 refused attempts in the 30 days since.
    await addRows({
      status: WorkflowStatus.Success,
      count: GROWTH_LIMIT,
      daysAgo: 31,
    });
    await addRows({
      status: WorkflowStatus.WorkflowCountExceeded,
      count: 300,
      daysAgo: 20,
    });
    await addRows({
      status: WorkflowStatus.WorkflowCountExceeded,
      count: 300,
      daysAgo: 1,
    });

    expect(await counted()).toBe(0);

    expect(await attempt()).toEqual({ queued: 1 });

    expect(await rowsByStatus()).toEqual({
      [WorkflowStatus.Success]: GROWTH_LIMIT,
      [WorkflowStatus.WorkflowCountExceeded]: 600,
      [WorkflowStatus.Scheduled]: 1,
    });
    expect(await counted()).toBe(1);
  });

  test("runs until the limit, and not one more, with refusals in between", async () => {
    await addRows({
      status: WorkflowStatus.Success,
      count: GROWTH_LIMIT - 2,
      daysAgo: 5,
    });
    await addRows({
      status: WorkflowStatus.WorkflowCountExceeded,
      count: 50,
      daysAgo: 2,
    });

    expect(await attempt(4)).toEqual({ queued: 2 });

    expect(await rowsByStatus()).toEqual({
      [WorkflowStatus.Success]: GROWTH_LIMIT - 2,
      [WorkflowStatus.Scheduled]: 2,
      [WorkflowStatus.WorkflowCountExceeded]: 52,
    });
    expect(await counted()).toBe(GROWTH_LIMIT);
  });

  test("a schedule whose cron does not resolve is said as Not Scheduled, and is not counted", async () => {
    await addRows({ status: WorkflowStatus.Success, count: 7, daysAgo: 3 });

    await QueueWorkflow.addWorkflowToQueue(
      { workflowId: workflowId, returnValues: {} },
      "every day at noon",
    );

    expect(addJob).not.toHaveBeenCalled();
    expect(await rowsByStatus()).toEqual({
      [WorkflowStatus.Success]: 7,
      [WorkflowStatus.NotScheduled]: 1,
    });

    const logs: Array<{ logs: string }> = await database.query(
      `SELECT "logs" FROM "${schema}"."WorkflowLog" WHERE "projectId" = $1 AND "workflowStatus" = $2`,
      [projectId.toString(), WorkflowStatus.NotScheduled],
    );

    expect(logs[0]!.logs).toMatch(
      /: Workflow could not be scheduled\. The schedule "every day at noon" is not a valid cron expression\./,
    );
    expect(await counted()).toBe(7);
  });

  test("every run counts, however it ended, a test run too - none older than 30 days, nor another project's", async () => {
    for (const status of [
      WorkflowStatus.Scheduled,
      WorkflowStatus.Running,
      WorkflowStatus.Waiting,
      WorkflowStatus.Success,
      WorkflowStatus.Error,
      WorkflowStatus.Timeout,
    ]) {
      await addRows({ status: status, count: 2, daysAgo: 29 });
      await addRows({ status: status, count: 5, daysAgo: 31 });
      await addRows({
        status: status,
        count: 3,
        daysAgo: 4,
        projectId: ObjectID.generate(),
      });
    }

    await addRows({
      status: WorkflowStatus.Success,
      count: 1,
      daysAgo: 0,
      isTestRun: true,
    });
    await addRows({
      status: WorkflowStatus.WorkflowCountExceeded,
      count: 9,
      daysAgo: 0,
    });
    await addRows({
      status: WorkflowStatus.NotScheduled,
      count: 4,
      daysAgo: 0,
    });

    expect(await counted()).toBe(6 * 2 + 1);
  });

  test("a schedule's firing at the limit does not run: its row says why in a refused webhook run's words, and the count stays where it was (#12521)", async () => {
    await addRows({
      status: WorkflowStatus.Success,
      count: GROWTH_LIMIT,
      daysAgo: 10,
    });

    // A call to the workflow's webhook, refused; then its schedule fires, three times.
    expect(await attempt()).toEqual({ queued: 0 });
    await scheduleFires();
    await scheduleFires();
    await scheduleFires();

    expect(fired).toBe(0);
    expect(await rowsByStatus()).toEqual({
      [WorkflowStatus.Success]: GROWTH_LIMIT,
      [WorkflowStatus.WorkflowCountExceeded]: 4,
    });

    const refusal: string = `Workflow cannot run because it already ran ${GROWTH_LIMIT} in the last 30 days. Your current plan limit is ${GROWTH_LIMIT}`;

    expect(await logsOf(WorkflowStatus.WorkflowCountExceeded)).toEqual([
      refusal,
      refusal,
      refusal,
      refusal,
    ]);
    expect(await counted()).toBe(GROWTH_LIMIT);
  });

  test("once its runs are more than 30 days old, the schedule's next firing runs, and is counted, however many firings were refused since (#12521)", async () => {
    // Its last runs, 31 days ago; then a schedule every five minutes, refused for a day.
    await addRows({
      status: WorkflowStatus.Success,
      count: GROWTH_LIMIT,
      daysAgo: 31,
    });
    await addRows({
      status: WorkflowStatus.WorkflowCountExceeded,
      count: 288,
      daysAgo: 1,
    });

    expect(await counted()).toBe(0);

    await scheduleFires();

    expect(fired).toBe(1);
    expect(await rowsByStatus()).toEqual({
      [WorkflowStatus.Success]: GROWTH_LIMIT + 1,
      [WorkflowStatus.WorkflowCountExceeded]: 288,
    });
    expect(await counted()).toBe(1);

    // Back at the limit: the next firing is refused again.
    await addRows({
      status: WorkflowStatus.Success,
      count: GROWTH_LIMIT - 1,
      daysAgo: 2,
    });

    await scheduleFires();

    expect(fired).toBe(1);
    expect(await rowsByStatus()).toEqual({
      [WorkflowStatus.Success]: GROWTH_LIMIT * 2,
      [WorkflowStatus.WorkflowCountExceeded]: 289,
    });
    expect(await counted()).toBe(GROWTH_LIMIT);
  });
});
