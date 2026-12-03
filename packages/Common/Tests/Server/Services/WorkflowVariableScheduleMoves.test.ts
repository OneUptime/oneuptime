import WorkflowVariableService from "../../../Server/Services/WorkflowVariableService";
import CreateBy from "../../../Server/Types/Database/CreateBy";
import DeleteBy from "../../../Server/Types/Database/DeleteBy";
import {
  OnCreate,
  OnDelete,
  OnUpdate,
} from "../../../Server/Types/Database/Hooks";
import UpdateBy from "../../../Server/Types/Database/UpdateBy";
import logger from "../../../Server/Utils/Logger";
import WorkflowScheduleVariables from "../../../Server/Utils/Workflow/WorkflowScheduleVariables";
import WorkflowVariable from "../../../Models/DatabaseModels/WorkflowVariable";
import ObjectID from "../../../Types/ObjectID";
import { getJestSpyOn } from "../../Spy";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * A VARIABLE CREATED OR CHANGED MOVES THE SCHEDULES THAT NAME IT (#12481).
 *
 * WorkflowVariableService's hooks: a variable created, or one whose name or
 * value changes, hands the variables as saved - read again by id, with
 * their name, workflow and project - to WorkflowScheduleVariables, which
 * asks the workflow service to put each schedule that names them on the
 * queue again. Any other change, and a delete, moves nothing. None of it
 * ever fails the save.
 *
 * The hooks are protected, and ordinary prototype methods at runtime, so
 * they are reached through a structural cast, as WorkflowVariableOAuthHooks
 * does.
 */

type Spy = ReturnType<typeof getJestSpyOn>;

const PROJECT_ID: ObjectID = new ObjectID(
  "ffff1111-1111-4111-8111-111111111111",
);
const VARIABLE_ID: ObjectID = new ObjectID(
  "ffff2222-2222-4222-8222-222222222222",
);
const OTHER_VARIABLE_ID: ObjectID = new ObjectID(
  "ffff3333-3333-4333-8333-333333333333",
);

interface ServiceInternals {
  onCreateSuccess: (
    onCreate: OnCreate<WorkflowVariable>,
    createdItem: WorkflowVariable,
  ) => Promise<WorkflowVariable>;
  onUpdateSuccess: (
    onUpdate: OnUpdate<WorkflowVariable>,
    updatedItemIds: Array<ObjectID>,
  ) => Promise<OnUpdate<WorkflowVariable>>;
  onDeleteSuccess: (
    onDelete: OnDelete<WorkflowVariable>,
    itemIdsBeforeDelete: Array<ObjectID>,
  ) => Promise<OnDelete<WorkflowVariable>>;
}

function internals(): ServiceInternals {
  const service: ServiceInternals =
    WorkflowVariableService as unknown as ServiceInternals;

  return {
    onCreateSuccess: service.onCreateSuccess.bind(WorkflowVariableService),
    onUpdateSuccess: service.onUpdateSuccess.bind(WorkflowVariableService),
    onDeleteSuccess: service.onDeleteSuccess.bind(WorkflowVariableService),
  };
}

function saved(id: ObjectID, name: string): WorkflowVariable {
  const variable: WorkflowVariable = new WorkflowVariable();
  variable.id = id;
  variable.name = name;
  variable.projectId = PROJECT_ID;
  return variable;
}

function update(data: Record<string, unknown>): OnUpdate<WorkflowVariable> {
  return {
    updateBy: {
      query: { _id: VARIABLE_ID.toString() },
      data: data,
      props: { isRoot: true },
    } as unknown as UpdateBy<WorkflowVariable>,
    carryForward: null,
  };
}

let findBy: Spy;
let move: Spy;

beforeEach(() => {
  for (const level of ["debug", "info", "warn", "error"] as const) {
    getJestSpyOn(logger, level).mockImplementation(() => {
      return undefined;
    });
  }

  // The variables as saved, read again by id.
  findBy = getJestSpyOn(WorkflowVariableService, "findBy").mockImplementation(
    async (read: {
      query: { _id: unknown };
    }): Promise<Array<WorkflowVariable>> => {
      void read;
      return [saved(VARIABLE_ID, "cron"), saved(OTHER_VARIABLE_ID, "hour")];
    },
  );

  move = getJestSpyOn(
    WorkflowScheduleVariables,
    "moveSchedulesNaming",
  ).mockResolvedValue(1 as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("WorkflowVariableService: the schedules a saved variable moves", () => {
  test("a variable created moves the schedules that name it, read again as it was saved", async () => {
    const created: WorkflowVariable = saved(VARIABLE_ID, "cron");

    expect(
      await internals().onCreateSuccess(
        {
          createBy: {
            data: created,
            props: { isRoot: true },
          } as CreateBy<WorkflowVariable>,
          carryForward: null,
        },
        created,
      ),
    ).toBe(created);

    const read: {
      query: { _id: { objectLiteralParameters?: Record<string, unknown> } };
      select: Record<string, boolean>;
      limit: number;
      props: { isRoot: boolean };
    } = findBy.mock.calls[0]![0] as {
      query: { _id: { objectLiteralParameters?: Record<string, unknown> } };
      select: Record<string, boolean>;
      limit: number;
      props: { isRoot: boolean };
    };

    // By the id it was saved with.
    expect(Object.values(read.query._id.objectLiteralParameters || {})).toEqual(
      [[VARIABLE_ID.toString()]],
    );
    expect(read.select).toEqual({
      _id: true,
      name: true,
      workflowId: true,
      projectId: true,
    });
    expect(read.limit).toBe(1);
    expect(read.props.isRoot).toBe(true);
    expect(move).toHaveBeenCalledTimes(1);
    expect(
      (move.mock.calls[0]![0] as Array<WorkflowVariable>).map(
        (variable: WorkflowVariable): string => {
          return variable.name!;
        },
      ),
    ).toEqual(["cron", "hour"]);
  });

  test("a new value, or a new name, moves the schedules that name the variables changed", async () => {
    for (const data of [
      { content: "*/5 * * * *" },
      { name: "cron2" },
      { name: "cron2", content: "0 * * * *", description: "Every hour" },
    ]) {
      move.mockClear();

      await internals().onUpdateSuccess(update(data), [
        VARIABLE_ID,
        OTHER_VARIABLE_ID,
      ]);

      expect(move).toHaveBeenCalledTimes(1);
    }

    expect(
      (findBy.mock.calls[findBy.mock.calls.length - 1]![0] as { limit: number })
        .limit,
    ).toBe(2);
  });

  test("a change to anything else moves nothing, nor does an update that changed no row", async () => {
    for (const data of [{ description: "Every hour" }, { isSecret: true }]) {
      await internals().onUpdateSuccess(update(data), [VARIABLE_ID]);
    }

    await internals().onUpdateSuccess(update({ content: "0 * * * *" }), []);

    expect(move).not.toHaveBeenCalled();
    expect(findBy).not.toHaveBeenCalled();
  });

  test("a variable deleted moves nothing: the schedule stays as it is until the workflow is saved", async () => {
    await internals().onDeleteSuccess(
      {
        deleteBy: {
          query: { _id: VARIABLE_ID.toString() },
          props: { isRoot: true },
        } as unknown as DeleteBy<WorkflowVariable>,
        carryForward: null,
      },
      [VARIABLE_ID],
    );

    expect(move).not.toHaveBeenCalled();
  });

  test("never fails the save: a read that fails is logged and the hook returns as it would", async () => {
    findBy.mockRejectedValueOnce(new Error("database went away"));

    const onUpdate: OnUpdate<WorkflowVariable> = update({
      content: "0 * * * *",
    });

    await expect(
      internals().onUpdateSuccess(onUpdate, [VARIABLE_ID]),
    ).resolves.toBe(onUpdate);
    expect(move).not.toHaveBeenCalled();
    expect(logger.error).toHaveBeenCalledWith(
      expect.stringContaining(
        "the schedule reconciler moves them within the hour",
      ),
    );
  });
});
