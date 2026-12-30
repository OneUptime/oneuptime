import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  act,
  cleanup,
  renderHook,
  RenderHookResult,
} from "@testing-library/react";
import getJestMockFunction, { MockFunction } from "../../../MockType";

/*
 * THE NAMES OF THE API KEYS AND WORKFLOWS A LIST'S ROWS SAY MADE THEM
 * (#22020): read once each, only for a reader who may read them, and never
 * in the way of the list.
 */
import ApiKey from "../../../../Models/DatabaseModels/ApiKey";
import Workflow from "../../../../Models/DatabaseModels/Workflow";
import Includes from "../../../../Types/BaseDatabase/Includes";
import RecordActorType from "../../../../Types/Database/RecordActor";
import { RecordActivityActor } from "../../../../UI/Components/Detail/DetailRecordActivity";
import useRecordActorNames, {
  RecordActorNames,
} from "../../../../UI/Components/RecordActor/UseRecordActorNames";
import ModelAPI from "../../../../UI/Utils/ModelAPI/ModelAPI";
import PermissionGate from "../../../../UI/Utils/PermissionGate";

const TERRAFORM: string = "44444444-4444-4444-8444-444444444444";
const PULUMI: string = "44444444-4444-4444-8444-555555555555";
const ONBOARDING: string = "55555555-5555-4555-8555-555555555555";

const NAMES: Record<string, string> = {
  [TERRAFORM]: "Terraform",
  [PULUMI]: "Pulumi",
  [ONBOARDING]: "Customer onboarding",
};

const key: (id: string) => RecordActivityActor = (
  id: string,
): RecordActivityActor => {
  return { type: RecordActorType.ApiKey, actorId: id };
};
const workflow: (id: string) => RecordActivityActor = (
  id: string,
): RecordActivityActor => {
  return { type: RecordActorType.Workflow, actorId: id };
};

const getList: MockFunction = getJestMockFunction();

type Read = { modelType: unknown; ids: Array<string>; select: unknown };

const reads: () => Array<Read> = (): Array<Read> => {
  return getList.mock.calls.map((call: Array<any>): Read => {
    return {
      modelType: call[0].modelType,
      ids: (call[0].query["_id"] as Includes).values.map(String),
      select: call[0].select,
    };
  });
};

const useNames: () => RecordActorNames = (): RecordActorNames => {
  return useRecordActorNames({
    modelAPI: { getList: getList } as unknown as typeof ModelAPI,
  });
};

const start: () => RenderHookResult<
  RecordActorNames,
  unknown
> = (): RenderHookResult<RecordActorNames, unknown> => {
  return renderHook(useNames);
};

beforeEach(() => {
  getList.mockReset();
  getList.mockImplementation(
    async (data: {
      modelType: { new (): ApiKey | Workflow };
      query: { _id: Includes };
    }): Promise<unknown> => {
      const records: Array<ApiKey | Workflow> = data.query._id.values
        .map(String)
        .filter((id: string): boolean => {
          return Boolean(NAMES[id]);
        })
        .map((id: string): ApiKey | Workflow => {
          const record: ApiKey | Workflow = new data.modelType();
          record._id = id;
          record.name = NAMES[id]!;
          return record;
        });

      return { data: records, count: records.length, skip: 0, limit: 500 };
    },
  );
  jest.spyOn(PermissionGate, "canReadColumn").mockReturnValue(true);
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("the names of what made a list's rows", () => {
  test("are read by their ids, the keys in one request and the workflows in another", async () => {
    const { result } = start();

    expect(result.current.getName(TERRAFORM)).toBeUndefined();

    await act(async (): Promise<void> => {
      result.current.readNames([
        key(TERRAFORM),
        null,
        key(PULUMI),
        workflow(ONBOARDING),
        key(TERRAFORM),
        { type: RecordActorType.User, personName: "Ada Lovelace" },
        { type: RecordActorType.System },
      ]);
    });

    expect(reads()).toEqual([
      {
        modelType: ApiKey,
        ids: [TERRAFORM, PULUMI],
        select: expect.objectContaining({ name: true }),
      },
      {
        modelType: Workflow,
        ids: [ONBOARDING],
        select: expect.objectContaining({ name: true }),
      },
    ]);
    expect(result.current.getName(TERRAFORM)).toBe("Terraform");
    expect(result.current.getName(ONBOARDING)).toBe("Customer onboarding");
  });

  test("a list that keeps its cells is told when one arrives", async () => {
    const { result } = start();
    const before: number = result.current.version;

    await act(async (): Promise<void> => {
      result.current.readNames([key(TERRAFORM)]);
    });

    expect(result.current.version).toBeGreaterThan(before);
  });

  test("the next page asks only for the ones it has not met, one that names nothing included", async () => {
    const gone: string = "44444444-4444-4444-8444-666666666666";
    const { result } = start();

    await act(async (): Promise<void> => {
      result.current.readNames([key(TERRAFORM), key(gone)]);
    });
    await act(async (): Promise<void> => {
      result.current.readNames([key(TERRAFORM), key(gone), key(PULUMI)]);
    });
    await act(async (): Promise<void> => {
      result.current.readNames([key(TERRAFORM), key(gone), key(PULUMI)]);
    });

    expect(
      reads().map((read: Read): Array<string> => {
        return read.ids;
      }),
    ).toEqual([[TERRAFORM, gone], [PULUMI]]);
    expect(result.current.getName(gone)).toBeUndefined();
  });

  test("a reader who may not read the project's keys asks for none, and reads the workflows", async () => {
    jest
      .spyOn(PermissionGate, "canReadColumn")
      .mockImplementation((model: unknown): boolean => {
        return !(model instanceof ApiKey);
      });

    const { result } = start();

    await act(async (): Promise<void> => {
      result.current.readNames([key(TERRAFORM), workflow(ONBOARDING)]);
    });

    expect(
      reads().map((read: Read): unknown => {
        return read.modelType;
      }),
    ).toEqual([Workflow]);
    expect(result.current.getName(TERRAFORM)).toBeUndefined();
  });

  test("a read the server refuses leaves the kind, and breaks nothing", async () => {
    getList.mockImplementation(async (): Promise<never> => {
      throw new Error("Not today.");
    });

    const { result } = start();

    await act(async (): Promise<void> => {
      result.current.readNames([key(TERRAFORM)]);
    });

    expect(result.current.getName(TERRAFORM)).toBeUndefined();
  });

  test("the function that names them is one and the same for the list's life: its columns hold it", async () => {
    const { result, rerender } = start();
    const getName: RecordActorNames["getName"] = result.current.getName;

    await act(async (): Promise<void> => {
      result.current.readNames([key(TERRAFORM)]);
    });
    rerender();

    expect(result.current.getName).toBe(getName);
    expect(getName(TERRAFORM)).toBe("Terraform");
  });

  test("names that arrive after the list is gone change nothing on the page", async () => {
    let answer: () => void = (): void => {};

    getList.mockImplementation((): Promise<unknown> => {
      return new Promise((resolve: (value: unknown) => void) => {
        answer = (): void => {
          const record: ApiKey = new ApiKey();
          record._id = TERRAFORM;
          record.name = "Terraform";
          resolve({ data: [record], count: 1, skip: 0, limit: 500 });
        };
      });
    });

    const { result, unmount } = start();
    const version: number = result.current.version;

    act((): void => {
      result.current.readNames([key(TERRAFORM)]);
    });
    unmount();

    await act(async (): Promise<void> => {
      answer();
    });

    expect(result.current.version).toBe(version);
  });
});
