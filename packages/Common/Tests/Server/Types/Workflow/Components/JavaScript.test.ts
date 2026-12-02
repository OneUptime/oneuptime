import { WorkflowScriptTimeoutInMS } from "../../../../../Server/EnvironmentConfig";
import JavaScriptCode from "../../../../../Server/Types/Workflow/Components/JavaScript";
import {
  RunOptions,
  RunReturnType,
} from "../../../../../Server/Types/Workflow/ComponentCode";
import VMUtil from "../../../../../Server/Utils/VM/VMAPI";
import Exception from "../../../../../Types/Exception/Exception";
import ObjectID from "../../../../../Types/ObjectID";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

jest.mock("../../../../../Server/Utils/VM/VMAPI", () => {
  return {
    __esModule: true,
    default: {
      runCodeInSandbox: jest.fn(),
    },
  };
});

function makeOptions(overrides: Partial<RunOptions> = {}): RunOptions {
  return {
    log: jest.fn() as RunOptions["log"],
    workflowLogId: ObjectID.generate(),
    workflowId: ObjectID.generate(),
    projectId: ObjectID.generate(),
    onError: ((exception: Exception): Exception => {
      return exception;
    }) as RunOptions["onError"],
    executeWorkflow: async (): Promise<void> => {},
    ...overrides,
  };
}

describe("JavaScript workflow component", () => {
  afterEach(() => {
    jest.clearAllMocks();
    jest.restoreAllMocks();
  });

  test("returns the script diagnostic through the Error port", async () => {
    jest
      .spyOn(VMUtil, "runCodeInSandbox")
      .mockRejectedValue(new Error("Unexpected token") as never);

    const result: RunReturnType = await new JavaScriptCode().run(
      { code: "invalid code", arguments: {} },
      makeOptions(),
    );

    expect(result.executePort?.id).toBe("error");
    expect(result.returnValues).toEqual({ error: "Unexpected token" });
  });

  test("caps script timeout to remaining workflow budget when remaining budget is smaller", async () => {
    const runSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(VMUtil, "runCodeInSandbox")
      .mockResolvedValue({
        returnValue: "ok",
        logMessages: [],
      } as never);

    const smallerBudgetMs: number = Math.max(
      50,
      Math.floor(WorkflowScriptTimeoutInMS / 4),
    );

    const result: RunReturnType = await new JavaScriptCode().run(
      { code: "return 'ok';", arguments: {} },
      makeOptions({
        getRemainingExecutionTimeInMs: (): number => {
          return smallerBudgetMs;
        },
      }),
    );

    expect(result.executePort?.id).toBe("success");
    expect(runSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        options: expect.objectContaining({
          timeout: smallerBudgetMs,
        }),
      }),
    );
  });

  test("uses WorkflowScriptTimeoutInMS when remaining workflow budget is larger", async () => {
    const runSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(VMUtil, "runCodeInSandbox")
      .mockResolvedValue({
        returnValue: "ok",
        logMessages: [],
      } as never);

    await new JavaScriptCode().run(
      { code: "return 'ok';", arguments: {} },
      makeOptions({
        getRemainingExecutionTimeInMs: (): number => {
          return WorkflowScriptTimeoutInMS + 60_000;
        },
      }),
    );

    expect(runSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        options: expect.objectContaining({
          timeout: WorkflowScriptTimeoutInMS,
        }),
      }),
    );
  });

  test("fails immediately without invoking sandbox when workflow budget is exhausted", async () => {
    const runSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
      VMUtil,
      "runCodeInSandbox",
    );

    const result: RunReturnType = await new JavaScriptCode().run(
      { code: "return 'ok';", arguments: {} },
      makeOptions({
        getRemainingExecutionTimeInMs: (): number => {
          return 0;
        },
      }),
    );

    expect(runSpy).not.toHaveBeenCalled();
    expect(result.executePort?.id).toBe("error");
    expect(String(result.returnValues["error"])).toContain(
      "Not enough workflow execution time remains",
    );
  });
});
