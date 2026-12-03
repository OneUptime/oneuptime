import WorkflowLog from "Common/Models/DatabaseModels/WorkflowLog";
import GlobalCache from "Common/Server/Infrastructure/GlobalCache";
import WorkflowLogService from "Common/Server/Services/WorkflowLogService";
import { RunArgumentsKeptOn } from "Common/Server/Types/Workflow/Workflow";
import logger from "Common/Server/Utils/Logger";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import { getRunAgainColumns } from "Common/Types/Workflow/WorkflowRunAgain";
import WorkflowRunArguments, {
  MAX_RUN_ARGUMENTS_BYTES_IN_JOB,
  RUN_ARGUMENTS_KEPT_OUT_AFTER_MS,
  RUN_ARGUMENTS_KEPT_OUT_SINCE_KEY,
  RUN_ARGUMENTS_NAMESPACE,
  RUN_ARGUMENTS_NOT_KEPT_MESSAGE,
  RUN_ARGUMENTS_TTL_SECONDS,
  RunArgumentsForJob,
} from "../../../FeatureSet/Workflow/Utils/WorkflowRunArguments";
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
 * WHAT A RUN STARTS WITH, KEPT OUT OF ITS QUEUE JOB WHEN IT IS LARGE (#12155).
 *
 * Valkey is an in-memory map here, and the run's log row a stub: what a real
 * Valkey and a real queue keep is WorkflowRunArgumentsValkey.test.ts's.
 */

const RUN_LOG_ID: ObjectID = new ObjectID(
  "12155000-0000-4000-8000-000000000001",
);

const DAY_MS: number = 24 * 60 * 60 * 1000;

// Values whose JSON is about `bytes` long.
function valuesOf(bytes: number, character: string = "x"): JSONObject {
  return {
    "request-headers": { "content-type": "application/json" },
    "request-params": {},
    "request-body": {
      alert: "Disk full on db-1",
      padding: character.repeat(bytes),
    },
  };
}

function jsonBytes(values: JSONObject): number {
  return Buffer.byteLength(JSON.stringify(values), "utf8");
}

let valkey: Map<string, string>;
let ttls: Map<string, number>;
let valkeyFails: boolean;

function markKeptOutSince(msAgo: number): void {
  valkey.set(
    `${RUN_ARGUMENTS_NAMESPACE}-${RUN_ARGUMENTS_KEPT_OUT_SINCE_KEY}`,
    String(Date.now() - msAgo),
  );
}

beforeEach(() => {
  valkey = new Map<string, string>();
  ttls = new Map<string, number>();
  valkeyFails = false;
  WorkflowRunArguments.resetKeptOutCheck();

  jest
    .spyOn(GlobalCache, "getString")
    .mockImplementation(
      async (namespace: string, key: string): Promise<string | null> => {
        if (valkeyFails) {
          throw new Error("Cache is not connected");
        }
        return valkey.get(`${namespace}-${key}`) || null;
      },
    );

  jest
    .spyOn(GlobalCache, "setString")
    .mockImplementation(
      async (
        namespace: string,
        key: string,
        value: string,
        options?: { expiresInSeconds?: number | undefined },
      ): Promise<void> => {
        if (valkeyFails) {
          throw new Error(
            "OOM command not allowed when used memory > 'maxmemory'",
          );
        }
        valkey.set(`${namespace}-${key}`, value);
        ttls.set(`${namespace}-${key}`, options?.expiresInSeconds || 0);
      },
    );

  jest
    .spyOn(GlobalCache, "setStringIfNotExists")
    .mockImplementation(
      async (
        namespace: string,
        key: string,
        value: string,
      ): Promise<boolean> => {
        if (valkeyFails) {
          throw new Error("Cache is not connected");
        }
        if (valkey.has(`${namespace}-${key}`)) {
          return false;
        }
        valkey.set(`${namespace}-${key}`, value);
        return true;
      },
    );

  jest
    .spyOn(GlobalCache, "deleteKey")
    .mockImplementation(
      async (namespace: string, key: string): Promise<void> => {
        if (valkeyFails) {
          throw new Error("Cache is not connected");
        }
        valkey.delete(`${namespace}-${key}`);
      },
    );

  jest.spyOn(logger, "warn").mockImplementation((): void => {
    return undefined;
  });
  jest.spyOn(logger, "debug").mockImplementation((): void => {
    return undefined;
  });
});

afterEach(() => {
  jest.restoreAllMocks();
  WorkflowRunArguments.resetKeptOutCheck();
});

// As QueueWorkflow calls it: with what the run's log row kept.
async function keepForJob(values: JSONObject): Promise<RunArgumentsForJob> {
  return WorkflowRunArguments.keepForJob({
    workflowLogId: RUN_LOG_ID,
    returnValues: values,
    keptOnRunLog: getRunAgainColumns({ returnValues: values }).triggerValues,
  });
}

describe("what a run's job carries", () => {
  test("values up to 256 KB of JSON: all of them, as before, and nothing is written", async () => {
    markKeptOutSince(2 * DAY_MS);
    const values: JSONObject = valuesOf(MAX_RUN_ARGUMENTS_BYTES_IN_JOB - 200);
    expect(jsonBytes(values)).toBeLessThanOrEqual(
      MAX_RUN_ARGUMENTS_BYTES_IN_JOB,
    );

    const forJob: RunArgumentsForJob = await keepForJob(values);

    expect(forJob.returnValues).toBe(values);
    expect(forJob.keptOn).toBeUndefined();
    expect(GlobalCache.setString).not.toHaveBeenCalled();
    // A small run does not even ask whether values may be kept out.
    expect(GlobalCache.getString).not.toHaveBeenCalled();
  });

  test("above 256 KB, when the run's log row kept them: none, and the job says they are on the row", async () => {
    markKeptOutSince(2 * DAY_MS);
    const values: JSONObject = valuesOf(512 * 1024);

    const forJob: RunArgumentsForJob = await keepForJob(values);

    expect(forJob).toEqual({
      returnValues: {},
      keptOn: RunArgumentsKeptOn.RunLog,
    });
    // They are in Postgres already: nothing is written to Valkey.
    expect(GlobalCache.setString).not.toHaveBeenCalled();
  });

  test("above the 1 MB a row keeps: none, and they wait in Valkey for 7 days at most", async () => {
    markKeptOutSince(2 * DAY_MS);
    const values: JSONObject = valuesOf(2 * 1024 * 1024);
    expect(getRunAgainColumns({ returnValues: values }).canRunAgain).toBe(
      false,
    );

    const forJob: RunArgumentsForJob = await keepForJob(values);

    expect(forJob).toEqual({
      returnValues: {},
      keptOn: RunArgumentsKeptOn.Valkey,
    });
    const key: string = `${RUN_ARGUMENTS_NAMESPACE}-${RUN_LOG_ID.toString()}`;
    expect(JSON.parse(valkey.get(key)!)).toEqual(values);
    expect(ttls.get(key)).toBe(RUN_ARGUMENTS_TTL_SECONDS);
    expect(RUN_ARGUMENTS_TTL_SECONDS).toBe(7 * 24 * 60 * 60);
  });

  test("a test of one step, whose values its row never keeps: above 256 KB they wait in Valkey", async () => {
    markKeptOutSince(2 * DAY_MS);
    const values: JSONObject = valuesOf(300 * 1024);

    const forJob: RunArgumentsForJob = await WorkflowRunArguments.keepForJob({
      workflowLogId: RUN_LOG_ID,
      returnValues: values,
      keptOnRunLog: getRunAgainColumns({
        returnValues: values,
        runOnlyComponentId: "log-1",
      }).triggerValues,
    });

    expect(forJob.keptOn).toBe(RunArgumentsKeptOn.Valkey);
  });

  test("bytes are counted, not characters: 150,000 two-byte characters are kept out", async () => {
    markKeptOutSince(2 * DAY_MS);
    const values: JSONObject = valuesOf(150_000, "é");
    expect(JSON.stringify(values).length).toBeLessThan(
      MAX_RUN_ARGUMENTS_BYTES_IN_JOB,
    );
    expect(jsonBytes(values)).toBeGreaterThan(MAX_RUN_ARGUMENTS_BYTES_IN_JOB);

    expect((await keepForJob(values)).keptOn).toBe(RunArgumentsKeptOn.RunLog);
  });

  test("when Valkey cannot take them: all of them, as before, and it is said", async () => {
    markKeptOutSince(2 * DAY_MS);
    await WorkflowRunArguments.mayKeepOutOfJob();
    valkeyFails = true;
    const values: JSONObject = valuesOf(2 * 1024 * 1024);

    const forJob: RunArgumentsForJob = await keepForJob(values);

    expect(forJob.returnValues).toBe(values);
    expect(forJob.keptOn).toBeUndefined();
    expect(logger.warn).toHaveBeenCalledWith(
      expect.stringContaining("so its queue job carries them"),
    );
  });
});

describe("while a server of the release before may still take a job", () => {
  test("the first large run marks the time, and its job carries its values", async () => {
    const values: JSONObject = valuesOf(512 * 1024);

    const forJob: RunArgumentsForJob = await keepForJob(values);

    expect(forJob.returnValues).toBe(values);
    expect(forJob.keptOn).toBeUndefined();
    const since: number = Number(
      valkey.get(
        `${RUN_ARGUMENTS_NAMESPACE}-${RUN_ARGUMENTS_KEPT_OUT_SINCE_KEY}`,
      ),
    );
    expect(Math.abs(Date.now() - since)).toBeLessThan(60_000);
  });

  test("within the day after that mark, jobs carry their values", async () => {
    markKeptOutSince(RUN_ARGUMENTS_KEPT_OUT_AFTER_MS - 60_000);

    expect((await keepForJob(valuesOf(512 * 1024))).keptOn).toBeUndefined();
    expect(RUN_ARGUMENTS_KEPT_OUT_AFTER_MS).toBe(DAY_MS);
  });

  test("a day after it, they are kept out, and the mark is not read again", async () => {
    markKeptOutSince(RUN_ARGUMENTS_KEPT_OUT_AFTER_MS + 60_000);

    expect((await keepForJob(valuesOf(512 * 1024))).keptOn).toBe(
      RunArgumentsKeptOn.RunLog,
    );
    expect((await keepForJob(valuesOf(512 * 1024))).keptOn).toBe(
      RunArgumentsKeptOn.RunLog,
    );
    expect(GlobalCache.getString).toHaveBeenCalledTimes(1);
  });

  test("a server reads the mark at most every five minutes until the day has passed", async () => {
    markKeptOutSince(60_000);

    await keepForJob(valuesOf(512 * 1024));
    await keepForJob(valuesOf(512 * 1024));

    expect(GlobalCache.getString).toHaveBeenCalledTimes(1);
  });

  test("when Valkey cannot say, jobs carry their values", async () => {
    valkeyFails = true;
    const values: JSONObject = valuesOf(512 * 1024);

    expect((await keepForJob(values)).returnValues).toBe(values);
  });
});

describe("what a run reads back", () => {
  test("from its log row", async () => {
    const values: JSONObject = valuesOf(512 * 1024);
    const row: WorkflowLog = new WorkflowLog();
    row.triggerValues = getRunAgainColumns({ returnValues: values })
      .triggerValues as string;
    const findOneById: SpyInstance<typeof WorkflowLogService.findOneById> = jest
      .spyOn(WorkflowLogService, "findOneById")
      .mockResolvedValue(row);

    await expect(
      WorkflowRunArguments.read({
        workflowLogId: RUN_LOG_ID,
        keptOn: RunArgumentsKeptOn.RunLog,
      }),
    ).resolves.toEqual(values);
    expect(findOneById).toHaveBeenCalledWith(
      expect.objectContaining({
        id: RUN_LOG_ID,
        select: { triggerValues: true },
        props: { isRoot: true },
      }),
    );
  });

  test("from Valkey", async () => {
    markKeptOutSince(2 * DAY_MS);
    const values: JSONObject = valuesOf(2 * 1024 * 1024);
    await keepForJob(values);

    await expect(
      WorkflowRunArguments.read({
        workflowLogId: RUN_LOG_ID,
        keptOn: RunArgumentsKeptOn.Valkey,
      }),
    ).resolves.toEqual(values);
  });

  test("values that are no longer kept stop the run, with the reason its log gives", async () => {
    jest.spyOn(WorkflowLogService, "findOneById").mockResolvedValue(null);

    for (const keptOn of [
      RunArgumentsKeptOn.RunLog,
      RunArgumentsKeptOn.Valkey,
    ]) {
      await expect(
        WorkflowRunArguments.read({
          workflowLogId: RUN_LOG_ID,
          keptOn: keptOn,
        }),
      ).rejects.toThrow(RUN_ARGUMENTS_NOT_KEPT_MESSAGE);
    }

    await expect(
      WorkflowRunArguments.read({
        workflowLogId: null,
        keptOn: RunArgumentsKeptOn.Valkey,
      }),
    ).rejects.toThrow(RUN_ARGUMENTS_NOT_KEPT_MESSAGE);
  });
});

describe("once the run has run", () => {
  test("the values kept in Valkey for it are deleted", async () => {
    markKeptOutSince(2 * DAY_MS);
    await keepForJob(valuesOf(2 * 1024 * 1024));

    await WorkflowRunArguments.forget({
      workflowLogId: RUN_LOG_ID,
      argumentsKeptOn: RunArgumentsKeptOn.Valkey,
    });

    expect(
      valkey.has(`${RUN_ARGUMENTS_NAMESPACE}-${RUN_LOG_ID.toString()}`),
    ).toBe(false);
  });

  test("values on the log row stay there, so the run can be run again", async () => {
    await WorkflowRunArguments.forget({
      workflowLogId: RUN_LOG_ID,
      argumentsKeptOn: RunArgumentsKeptOn.RunLog,
    });
    await WorkflowRunArguments.forget({
      workflowLogId: RUN_LOG_ID,
      argumentsKeptOn: undefined,
    });

    expect(GlobalCache.deleteKey).not.toHaveBeenCalled();
  });

  test("a delete that fails is said, and does not fail the run", async () => {
    valkeyFails = true;

    await expect(
      WorkflowRunArguments.forget({
        workflowLogId: RUN_LOG_ID,
        argumentsKeptOn: RunArgumentsKeptOn.Valkey,
      }),
    ).resolves.toBeUndefined();
    expect(logger.warn).toHaveBeenCalledWith(
      expect.stringContaining("expire in at most 7 days"),
    );
  });
});
