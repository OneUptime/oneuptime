import CloudBudget from "../../../../Models/DatabaseModels/CloudBudget";
import CloudCommitment from "../../../../Models/DatabaseModels/CloudCommitment";
import CloudCostSetting from "../../../../Models/DatabaseModels/CloudCostSetting";
import GlobalCache from "../../../../Server/Infrastructure/GlobalCache";
import CloudBudgetService from "../../../../Server/Services/CloudBudgetService";
import CloudCommitmentService from "../../../../Server/Services/CloudCommitmentService";
import CloudCostSettingService from "../../../../Server/Services/CloudCostSettingService";
import CloudBudgetEvaluator from "../../../../Server/Utils/CloudConnection/CloudBudgetEvaluator";
import CloudCommitmentAlertEvaluator from "../../../../Server/Utils/CloudConnection/CloudCommitmentAlertEvaluator";
import CloudBudgetNotices from "../../../../Server/Utils/CloudCost/CloudBudgetNotices";
import JobDeadline from "../../../../Server/Utils/JobDeadline";
import { JOB_ROTATION_CURSOR_NAMESPACE } from "../../../../Server/Utils/JobRotation";
import logger from "../../../../Server/Utils/Logger";
import ObjectID from "../../../../Types/ObjectID";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

/*
 * THE HOURLY CLOUD CHECKS STOP AT THEIR DEADLINE, AND THE NEXT RUN CARRIES
 * ON WHERE THEY STOPPED (#12154).
 *
 * Cloud:EvaluateCloudBudgets goes through every enabled budget, and
 * Cloud:EvaluateCloudCommitments through every project with commitments or
 * cloud cost settings, one after another. On a large server a run took
 * longer than its 5-minute time limit, which marked it failed and gave its
 * lock back while it went on: the next run started beside it. Now each
 * starts no budget (or project) once its run's deadline has passed, and its
 * next run starts with the first it did not reach (JobRotation).
 *
 * Called without a job's run - by a test, say - each goes through all of
 * them in the order read, and keeps no place, as before.
 *
 * The services are stood in for, and the run's place is kept in memory in
 * place of Valkey (JobRotationValkey.test.ts is Valkey's).
 */

const BUDGETS_JOB: string = "Cloud:EvaluateCloudBudgets";
const COMMITMENTS_JOB: string = "Cloud:EvaluateCloudCommitments";

const ID_1: string = "10000000-0000-4000-8000-000000012154";
const ID_2: string = "20000000-0000-4000-8000-000000012154";
const ID_3: string = "30000000-0000-4000-8000-000000012154";
const ID_4: string = "40000000-0000-4000-8000-000000012154";

const PROJECT: string = "90000000-0000-4000-8000-000000012154";

type EvaluateBudget = (budget: CloudBudget, run: unknown) => Promise<void>;

let cursors: Map<string, string>;
let cacheCalls: number;
let order: Array<string>;

function budget(id: string): CloudBudget {
  const made: CloudBudget = new CloudBudget();
  made.id = new ObjectID(id);
  made.projectId = new ObjectID(PROJECT);
  return made;
}

function commitment(projectId: string): CloudCommitment {
  const made: CloudCommitment = new CloudCommitment();
  made.projectId = new ObjectID(projectId);
  return made;
}

function setting(projectId: string): CloudCostSetting {
  const made: CloudCostSetting = new CloudCostSetting();
  made.projectId = new ObjectID(projectId);
  return made;
}

beforeEach(() => {
  cursors = new Map<string, string>();
  cacheCalls = 0;
  order = [];

  jest
    .spyOn(GlobalCache, "getString")
    .mockImplementation(
      async (namespace: string, key: string): Promise<string | null> => {
        cacheCalls++;
        expect(namespace).toBe(JOB_ROTATION_CURSOR_NAMESPACE);
        return cursors.get(key) || null;
      },
    );
  jest
    .spyOn(GlobalCache, "setString")
    .mockImplementation(
      async (namespace: string, key: string, value: string): Promise<void> => {
        cacheCalls++;
        expect(namespace).toBe(JOB_ROTATION_CURSOR_NAMESPACE);
        cursors.set(key, value);
      },
    );

  jest.spyOn(logger, "warn").mockImplementation(() => {
    return undefined;
  });
  jest.spyOn(logger, "error").mockImplementation(() => {
    return undefined;
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("Cloud:EvaluateCloudBudgets, every enabled budget", () => {
  let budgets: Array<CloudBudget>;
  // Called by each budget's check: the test's hook into the middle of a run.
  let onEvaluate: (id: string) => void;

  beforeEach(() => {
    // As Postgres returns them: not by id.
    budgets = [budget(ID_3), budget(ID_1), budget(ID_4), budget(ID_2)];
    onEvaluate = (): void => {};

    jest.spyOn(CloudBudgetNotices, "resume").mockImplementation((async () => {
      order.push("resume");
    }) as never);
    jest.spyOn(CloudBudgetService, "findBy").mockImplementation((async () => {
      order.push("find");
      return budgets;
    }) as never);
    jest
      .spyOn(
        CloudBudgetEvaluator as unknown as { evaluate: EvaluateBudget },
        "evaluate",
      )
      .mockImplementation(async (checked: CloudBudget): Promise<void> => {
        const id: string = checked.id!.toString();
        order.push(id);
        onEvaluate(id);
      });
  });

  test("without a job's run: every budget, in the order read, and no place kept", async () => {
    const checked: number = await CloudBudgetEvaluator.evaluateAll();

    expect(order).toEqual(["resume", "find", ID_3, ID_1, ID_4, ID_2]);
    expect(checked).toBe(4);
    expect(cacheCalls).toBe(0);
  });

  test("the job's run: every budget once, by id, the notices a stopped run left told first", async () => {
    const checked: number = await CloudBudgetEvaluator.evaluateAll({
      jobName: BUDGETS_JOB,
      deadline: new JobDeadline(),
    });

    expect(order).toEqual(["resume", "find", ID_1, ID_2, ID_3, ID_4]);
    expect(checked).toBe(4);
    expect(cursors.get(BUDGETS_JOB)).toBe(ID_4);
  });

  test("starts no budget once its deadline has passed; the budget in flight is finished", async () => {
    const deadline: JobDeadline = new JobDeadline();
    onEvaluate = (id: string): void => {
      if (id === ID_2) {
        deadline.end();
      }
    };

    const checked: number = await CloudBudgetEvaluator.evaluateAll({
      jobName: BUDGETS_JOB,
      deadline: deadline,
    });

    expect(order).toEqual(["resume", "find", ID_1, ID_2]);
    expect(checked).toBe(2);
    expect(cursors.get(BUDGETS_JOB)).toBe(ID_2);
    expect(logger.warn).toHaveBeenCalledWith(
      `${BUDGETS_JOB}: started 2 of 4 before its deadline passed; its next run carries on with the rest.`,
    );
  });

  test("the next run starts with the budgets the stopped one did not reach", async () => {
    const deadline: JobDeadline = new JobDeadline();
    onEvaluate = (id: string): void => {
      if (id === ID_2) {
        deadline.end();
      }
    };

    await CloudBudgetEvaluator.evaluateAll({
      jobName: BUDGETS_JOB,
      deadline: deadline,
    });

    order = [];
    onEvaluate = (): void => {};

    await CloudBudgetEvaluator.evaluateAll({
      jobName: BUDGETS_JOB,
      deadline: new JobDeadline(),
    });

    expect(order).toEqual(["resume", "find", ID_3, ID_4, ID_1, ID_2]);
  });

  test("a run whose deadline passed before it began still tells the notices left, and checks no budget", async () => {
    const deadline: JobDeadline = new JobDeadline();
    deadline.end();

    const checked: number = await CloudBudgetEvaluator.evaluateAll({
      jobName: BUDGETS_JOB,
      deadline: deadline,
    });

    expect(order).toEqual(["resume", "find"]);
    expect(checked).toBe(0);
  });
});

describe("Cloud:EvaluateCloudCommitments, every project with commitments or settings", () => {
  let evaluateProject: SpyInstance<
    typeof CloudCommitmentAlertEvaluator.evaluateProject
  >;
  let onEvaluate: (projectId: string) => void;

  beforeEach(() => {
    onEvaluate = (): void => {};

    jest
      .spyOn(CloudCommitmentService, "findBy")
      .mockImplementation((async () => {
        return [commitment(ID_3), commitment(ID_1), commitment(ID_3)];
      }) as never);
    jest
      .spyOn(CloudCostSettingService, "findBy")
      .mockImplementation((async () => {
        return [setting(ID_4), setting(ID_1), setting(ID_2)];
      }) as never);
    evaluateProject = jest
      .spyOn(CloudCommitmentAlertEvaluator, "evaluateProject")
      .mockImplementation(async (projectId: ObjectID): Promise<void> => {
        order.push(projectId.toString());
        onEvaluate(projectId.toString());
      });
  });

  test("without a job's run: each project once, in the order read, and no place kept", async () => {
    const checked: number = await CloudCommitmentAlertEvaluator.evaluateAll();

    expect(order).toEqual([ID_3, ID_1, ID_4, ID_2]);
    expect(checked).toBe(4);
    expect(evaluateProject).toHaveBeenCalledTimes(4);
    expect(cacheCalls).toBe(0);
  });

  test("starts no project once its deadline has passed, and the next run carries on with the rest", async () => {
    const deadline: JobDeadline = new JobDeadline();
    onEvaluate = (projectId: string): void => {
      if (projectId === ID_1) {
        deadline.end();
      }
    };

    expect(
      await CloudCommitmentAlertEvaluator.evaluateAll({
        jobName: COMMITMENTS_JOB,
        deadline: deadline,
      }),
    ).toBe(1);
    expect(order).toEqual([ID_1]);
    expect(cursors.get(COMMITMENTS_JOB)).toBe(ID_1);

    order = [];
    onEvaluate = (): void => {};

    expect(
      await CloudCommitmentAlertEvaluator.evaluateAll({
        jobName: COMMITMENTS_JOB,
        deadline: new JobDeadline(),
      }),
    ).toBe(4);
    expect(order).toEqual([ID_2, ID_3, ID_4, ID_1]);
  });

  test("each job keeps a place of its own", async () => {
    cursors.set(BUDGETS_JOB, ID_3);

    await CloudCommitmentAlertEvaluator.evaluateAll({
      jobName: COMMITMENTS_JOB,
      deadline: new JobDeadline(),
    });

    expect(order).toEqual([ID_1, ID_2, ID_3, ID_4]);
    expect(cursors.get(BUDGETS_JOB)).toBe(ID_3);
    expect(cursors.get(COMMITMENTS_JOB)).toBe(ID_4);
  });
});
