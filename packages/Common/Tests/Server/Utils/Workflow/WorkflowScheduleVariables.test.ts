import WorkflowService from "../../../../Server/Services/WorkflowService";
import logger from "../../../../Server/Utils/Logger";
import WorkflowScheduleVariables, {
  scheduleNamesVariable,
} from "../../../../Server/Utils/Workflow/WorkflowScheduleVariables";
import Workflow from "../../../../Models/DatabaseModels/Workflow";
import WorkflowVariable from "../../../../Models/DatabaseModels/WorkflowVariable";
import { LIMIT_PER_PROJECT } from "../../../../Types/Database/LimitMax";
import ObjectID from "../../../../Types/ObjectID";
import ComponentID from "../../../../Types/Workflow/ComponentID";
import { getJestSpyOn } from "../../../Spy";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * A SAVED VARIABLE MOVES THE SCHEDULES THAT NAME IT (#12481).
 *
 * A scheduled workflow's "Schedule at" can name a variable, and its cron is
 * worked out when the schedule is put on the Workflow queue. A variable
 * created or changed now asks the workflow service to put each schedule
 * that names it there again, as saving the workflow does: its own
 * workflow's, for a workflow's variable; every live scheduled workflow of
 * the project that names it, for a global one - and no other.
 *
 * The workflows are held in memory by a stand-in for WorkflowService's
 * reads that answers as Postgres would: by id, and by project, trigger and
 * whether the workflow is on.
 */

type Spy = ReturnType<typeof getJestSpyOn>;

const PROJECT_ID: ObjectID = new ObjectID(
  "eeee1111-1111-4111-8111-111111111111",
);
const OTHER_PROJECT_ID: ObjectID = new ObjectID(
  "eeee2222-2222-4222-8222-222222222222",
);

let workflows: Array<Workflow> = [];
let findBy: Spy;
let notify: Spy;

function addWorkflow(values: {
  schedule?: string | undefined;
  triggerId?: string | undefined;
  isEnabled?: boolean | undefined;
  isArchived?: boolean | undefined;
  projectId?: ObjectID | undefined;
}): Workflow {
  const workflow: Workflow = new Workflow();
  workflow.id = ObjectID.generate();
  workflow.projectId = values.projectId || PROJECT_ID;
  workflow.triggerId =
    values.triggerId === undefined ? ComponentID.Schedule : values.triggerId;
  workflow.triggerArguments =
    values.schedule === undefined ? {} : { schedule: values.schedule };
  workflow.isEnabled = values.isEnabled === undefined ? true : values.isEnabled;
  workflow.isArchived = Boolean(values.isArchived);

  workflows.push(workflow);
  return workflow;
}

function variable(values: {
  name?: string | undefined;
  workflowId?: ObjectID | undefined;
  projectId?: ObjectID | undefined;
}): WorkflowVariable {
  const saved: WorkflowVariable = new WorkflowVariable();
  saved.id = ObjectID.generate();
  saved.projectId = values.projectId || PROJECT_ID;

  if (values.name !== undefined) {
    saved.name = values.name;
  }

  if (values.workflowId) {
    saved.workflowId = values.workflowId;
  }

  return saved;
}

function idsOf(
  list: Array<{ id?: ObjectID | null | undefined }>,
): Array<string> {
  return list
    .map((item: { id?: ObjectID | null | undefined }): string => {
      return item.id!.toString();
    })
    .sort();
}

function notified(): Array<string> {
  return notify.mock.calls
    .map((call: Array<unknown>): string => {
      return (call[0] as ObjectID).toString();
    })
    .sort();
}

beforeEach(() => {
  workflows = [];

  for (const level of ["debug", "info", "warn", "error"] as const) {
    getJestSpyOn(logger, level).mockImplementation(() => {
      return undefined;
    });
  }

  getJestSpyOn(WorkflowService, "findOneById").mockImplementation(
    async (read: { id: ObjectID }): Promise<Workflow | null> => {
      return (
        workflows.find((workflow: Workflow): boolean => {
          return workflow.id!.toString() === read.id.toString();
        }) || null
      );
    },
  );

  findBy = getJestSpyOn(WorkflowService, "findBy").mockImplementation(
    async (read: {
      query: Record<string, unknown>;
      limit: number;
    }): Promise<Array<Workflow>> => {
      return workflows
        .filter((workflow: Workflow): boolean => {
          return (
            workflow.projectId!.toString() ===
              (read.query["projectId"] as ObjectID).toString() &&
            workflow.triggerId === read.query["triggerId"] &&
            workflow.isEnabled === read.query["isEnabled"]
          );
        })
        .slice(0, read.limit);
    },
  );

  notify = getJestSpyOn(
    WorkflowService,
    "notifyWorkflowService",
  ).mockResolvedValue(undefined as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("scheduleNamesVariable", () => {
  test("a schedule that is the variable, or has it in it, names it - as a save reads the placeholder, spaces inside the braces and all", () => {
    for (const schedule of [
      "{{global.variables.cron}}",
      "{{ global.variables.cron }}",
      "*/{{global.variables.cron}} * * * *",
      "0 {{global.variables.hour}} * * {{global.variables.cron}}",
    ]) {
      expect(
        scheduleNamesVariable({ schedule, scope: "global", name: "cron" }),
      ).toBe(true);
    }
  });

  test("another variable, the other scope, or a longer name is not this one", () => {
    for (const schedule of [
      "{{global.variables.cronExtra}}",
      "{{local.variables.cron}}",
      "{{global.variables.cro}}",
      "0 * * * *",
      "global.variables.cron",
    ]) {
      expect(
        scheduleNamesVariable({ schedule, scope: "global", name: "cron" }),
      ).toBe(false);
    }

    expect(
      scheduleNamesVariable({
        schedule: "{{local.variables.cron}}",
        scope: "local",
        name: "cron",
      }),
    ).toBe(true);
  });
});

describe("WorkflowScheduleVariables.findSchedulesNaming", () => {
  test("a workflow's own variable: that workflow, when its live schedule names it", async () => {
    const naming: Workflow = addWorkflow({
      schedule: "{{local.variables.cron}}",
    });

    expect(
      idsOf(
        (
          await WorkflowScheduleVariables.findSchedulesNaming([
            variable({ name: "cron", workflowId: naming.id! }),
          ])
        ).map((id: ObjectID) => {
          return { id };
        }),
      ),
    ).toEqual(idsOf([naming]));
    // A workflow's variable never reads the project's workflows.
    expect(findBy).not.toHaveBeenCalled();
  });

  test("a workflow's own variable moves nothing when its workflow names another, names the global one, is off, archived or not scheduled", async () => {
    const cases: Array<Workflow> = [
      addWorkflow({ schedule: "{{local.variables.hour}}" }),
      addWorkflow({ schedule: "{{global.variables.cron}}" }),
      addWorkflow({ schedule: "{{local.variables.cron}}", isEnabled: false }),
      addWorkflow({ schedule: "{{local.variables.cron}}", isArchived: true }),
      addWorkflow({
        schedule: "{{local.variables.cron}}",
        triggerId: ComponentID.Webhook,
      }),
    ];

    for (const workflow of cases) {
      expect(
        await WorkflowScheduleVariables.findSchedulesNaming([
          variable({ name: "cron", workflowId: workflow.id! }),
        ]),
      ).toEqual([]);
    }
  });

  test("a global variable: every live scheduled workflow of its project that names it, and no other", async () => {
    const naming: Array<Workflow> = [
      addWorkflow({ schedule: "{{global.variables.cron}}" }),
      addWorkflow({ schedule: "*/{{ global.variables.cron }} * * * *" }),
    ];

    addWorkflow({ schedule: "{{global.variables.hour}}" });
    addWorkflow({ schedule: "{{local.variables.cron}}" });
    addWorkflow({ schedule: "0 * * * *" });
    addWorkflow({ schedule: "{{global.variables.cron}}", isEnabled: false });
    addWorkflow({ schedule: "{{global.variables.cron}}", isArchived: true });
    addWorkflow({
      schedule: "{{global.variables.cron}}",
      projectId: OTHER_PROJECT_ID,
    });

    const found: Array<ObjectID> =
      await WorkflowScheduleVariables.findSchedulesNaming([
        variable({ name: "cron" }),
      ]);

    expect(
      idsOf(
        found.map((id: ObjectID) => {
          return { id };
        }),
      ),
    ).toEqual(idsOf(naming));

    // The project's scheduled workflows that are on: one read.
    expect(findBy).toHaveBeenCalledTimes(1);
    const read: {
      query: Record<string, unknown>;
      limit: number;
      props: { isRoot: boolean };
    } = findBy.mock.calls[0]![0] as {
      query: Record<string, unknown>;
      limit: number;
      props: { isRoot: boolean };
    };
    expect(read.query).toEqual({
      projectId: PROJECT_ID,
      triggerId: ComponentID.Schedule,
      isEnabled: true,
    });
    expect(read.limit).toBe(LIMIT_PER_PROJECT);
    expect(read.props.isRoot).toBe(true);
  });

  test("a workflow two saved variables name is moved once, and a variable without a name moves nothing", async () => {
    const both: Workflow = addWorkflow({
      schedule: "{{global.variables.minute}} {{global.variables.hour}} * * *",
    });

    const found: Array<ObjectID> =
      await WorkflowScheduleVariables.findSchedulesNaming([
        variable({ name: "minute" }),
        variable({ name: "hour" }),
        variable({}),
      ]);

    expect(
      found.map((id: ObjectID): string => {
        return id.toString();
      }),
    ).toEqual([both.id!.toString()]);
  });
});

describe("WorkflowScheduleVariables.moveSchedulesNaming", () => {
  test("asks the workflow service to put each schedule that names the variable on the queue again, as a save does", async () => {
    const naming: Array<Workflow> = [
      addWorkflow({ schedule: "{{global.variables.cron}}" }),
      addWorkflow({ schedule: "{{global.variables.cron}}" }),
    ];
    addWorkflow({ schedule: "{{global.variables.hour}}" });

    expect(
      await WorkflowScheduleVariables.moveSchedulesNaming([
        variable({ name: "cron" }),
      ]),
    ).toBe(2);
    expect(notified()).toEqual(idsOf(naming));
  });

  test("a schedule the workflow service could not move is logged, and the others are still moved", async () => {
    const naming: Array<Workflow> = [
      addWorkflow({ schedule: "{{global.variables.cron}}" }),
      addWorkflow({ schedule: "{{global.variables.cron}}" }),
    ];

    notify.mockRejectedValueOnce(new Error("connect ECONNREFUSED"));

    expect(
      await WorkflowScheduleVariables.moveSchedulesNaming([
        variable({ name: "cron" }),
      ]),
    ).toBe(1);
    expect(notified()).toEqual(idsOf(naming));
    expect(logger.error).toHaveBeenCalledWith(
      expect.stringContaining(
        "the schedule reconciler moves it within the hour",
      ),
    );
  });

  test("never throws: a read that fails is logged, and nothing is moved", async () => {
    findBy.mockRejectedValueOnce(new Error("database went away"));

    await expect(
      WorkflowScheduleVariables.moveSchedulesNaming([
        variable({ name: "cron" }),
      ]),
    ).resolves.toBe(0);
    expect(notify).not.toHaveBeenCalled();
    expect(logger.error).toHaveBeenCalled();
  });

  test("nothing named, nothing asked", async () => {
    addWorkflow({ schedule: "0 * * * *" });

    expect(
      await WorkflowScheduleVariables.moveSchedulesNaming([
        variable({ name: "cron" }),
      ]),
    ).toBe(0);
    expect(notify).not.toHaveBeenCalled();
  });
});
