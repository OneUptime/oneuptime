import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import GlobalCache from "../../../Server/Infrastructure/GlobalCache";
import JobDeadline from "../../../Server/Utils/JobDeadline";
import JobRotation, {
  JOB_ROTATION_CURSOR_NAMESPACE,
  JOB_ROTATION_CURSOR_TTL_SECONDS,
  JobRotationEntry,
  JobRotationResult,
  JobRotationRun,
  keyedEntries,
  orderForRotation,
} from "../../../Server/Utils/JobRotation";
import logger from "../../../Server/Utils/Logger";
import type { Mock } from "jest-mock";

/*
 * A JOB THAT GOES THROUGH EVERY TENANT STOPS AT ITS DEADLINE, AND ITS NEXT
 * RUN CARRIES ON WHERE IT STOPPED (#12154).
 *
 * These tests keep the cursor in memory, in place of Valkey: what Valkey
 * keeps across runs is JobRotationValkey.test.ts's.
 */

const JOB_NAME: string = "Test:GoesThroughEveryTenant";

interface Item {
  id: string | null;
}

function items(...ids: Array<string | null>): Array<Item> {
  return ids.map((id: string | null): Item => {
    return { id: id };
  });
}

function idOf(item: Item): string | null {
  return item.id;
}

function keysOf(entries: Array<JobRotationEntry<Item>>): Array<string> {
  return entries.map((entry: JobRotationEntry<Item>): string => {
    return entry.key;
  });
}

let cursors: Map<string, string>;
let calls: Array<string>;

beforeEach(() => {
  cursors = new Map<string, string>();
  calls = [];

  jest
    .spyOn(GlobalCache, "getString")
    .mockImplementation(
      async (namespace: string, key: string): Promise<string | null> => {
        calls.push(`read ${namespace}/${key}`);
        return cursors.get(key) || null;
      },
    );

  jest
    .spyOn(GlobalCache, "setString")
    .mockImplementation(
      async (namespace: string, key: string, value: string): Promise<void> => {
        calls.push(`save ${value}`);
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

describe("orderForRotation", () => {
  test("with no cursor, every item by key, from the first", () => {
    expect(
      keysOf(
        orderForRotation({
          items: items("c", "a", "d", "b"),
          getKey: idOf,
          startAfter: null,
        }),
      ),
    ).toEqual(["a", "b", "c", "d"]);
  });

  test("from just after the cursor to the last, then round from the first", () => {
    expect(
      keysOf(
        orderForRotation({
          items: items("c", "a", "e", "d", "b"),
          getKey: idOf,
          startAfter: "b",
        }),
      ),
    ).toEqual(["c", "d", "e", "a", "b"]);
  });

  test("a cursor between two keys starts at the next one: its item was removed", () => {
    expect(
      keysOf(
        orderForRotation({
          items: items("a", "c", "e"),
          getKey: idOf,
          startAfter: "b",
        }),
      ),
    ).toEqual(["c", "e", "a"]);
  });

  test("a cursor at or past the last key, or before the first, starts from the top", () => {
    for (const startAfter of ["e", "z", "0"]) {
      expect(
        keysOf(
          orderForRotation({
            items: items("b", "e", "a"),
            getKey: idOf,
            startAfter: startAfter,
          }),
        ),
      ).toEqual(["a", "b", "e"]);
    }
  });

  test("each key once, for its first item; an item with no key is left out", () => {
    const first: Item = { id: "b" };
    const entries: Array<JobRotationEntry<Item>> = orderForRotation({
      items: [first, { id: null }, { id: "a" }, { id: "b" }, { id: "" }],
      getKey: idOf,
      startAfter: null,
    });

    expect(keysOf(entries)).toEqual(["a", "b"]);
    expect(entries[1]!.item).toBe(first);
  });

  test("keys compare as their text does, not as the locale sorts them", () => {
    expect(
      keysOf(
        orderForRotation({
          items: items("b", "B", "a", "A", "10", "9"),
          getKey: idOf,
          startAfter: null,
        }),
      ),
    ).toEqual(["10", "9", "A", "B", "a", "b"]);
  });
});

describe("JobRotation.forEach", () => {
  test("works through every item, in key order, moving the cursor before each item's work", async () => {
    const result: JobRotationResult = await JobRotation.forEach({
      jobName: JOB_NAME,
      items: items("c", "a", "b"),
      getKey: idOf,
      deadline: JobDeadline.none(),
      work: async (item: Item): Promise<void> => {
        calls.push(`work ${item.id}`);
      },
    });

    expect(result).toEqual({
      total: 3,
      started: 3,
      failed: 0,
      stoppedAtDeadline: false,
    });
    expect(calls).toEqual([
      `read ${JOB_ROTATION_CURSOR_NAMESPACE}/${JOB_NAME}`,
      "save a",
      "work a",
      "save b",
      "work b",
      "save c",
      "work c",
    ]);
    expect(GlobalCache.setString).toHaveBeenCalledWith(
      JOB_ROTATION_CURSOR_NAMESPACE,
      JOB_NAME,
      "c",
      { expiresInSeconds: JOB_ROTATION_CURSOR_TTL_SECONDS },
    );
    expect(logger.warn).not.toHaveBeenCalled();
  });

  test("starts no item once the deadline has passed, not even the first", async () => {
    const deadline: JobDeadline = new JobDeadline();
    deadline.end();
    const work: Mock<(item: Item) => Promise<void>> = jest.fn(
      async (_item: Item): Promise<void> => {
        return undefined;
      },
    );

    const result: JobRotationResult = await JobRotation.forEach({
      jobName: JOB_NAME,
      items: items("a", "b"),
      getKey: idOf,
      deadline: deadline,
      work: work,
    });

    expect(work).not.toHaveBeenCalled();
    expect(GlobalCache.setString).not.toHaveBeenCalled();
    expect(result).toEqual({
      total: 2,
      started: 0,
      failed: 0,
      stoppedAtDeadline: true,
    });
    expect(logger.warn).toHaveBeenCalledWith(
      `${JOB_NAME}: started 0 of 2 before its deadline passed; its next run carries on with the rest.`,
    );
  });

  test("the item in flight as the deadline passes is finished, the next is not started, and the next run starts there", async () => {
    const deadline: JobDeadline = new JobDeadline();
    const worked: Array<string> = [];

    const first: JobRotationResult = await JobRotation.forEach({
      jobName: JOB_NAME,
      items: items("a", "b", "c", "d", "e"),
      getKey: idOf,
      deadline: deadline,
      work: async (item: Item): Promise<void> => {
        if (item.id === "b") {
          deadline.end();
        }

        worked.push(item.id!);
      },
    });

    expect(worked).toEqual(["a", "b"]);
    expect(first).toEqual({
      total: 5,
      started: 2,
      failed: 0,
      stoppedAtDeadline: true,
    });
    expect(cursors.get(JOB_NAME)).toBe("b");

    worked.length = 0;

    const second: JobRotationResult = await JobRotation.forEach({
      jobName: JOB_NAME,
      items: items("a", "b", "c", "d", "e"),
      getKey: idOf,
      deadline: JobDeadline.none(),
      work: async (item: Item): Promise<void> => {
        worked.push(item.id!);
      },
    });

    // The rest first, then round to the ones the first run reached.
    expect(worked).toEqual(["c", "d", "e", "a", "b"]);
    expect(second.stoppedAtDeadline).toBe(false);
    expect(cursors.get(JOB_NAME)).toBe("b");
  });

  test("an item that fails costs the others nothing, and is handed to onError", async () => {
    const worked: Array<string> = [];
    const failures: Array<string> = [];

    const result: JobRotationResult = await JobRotation.forEach({
      jobName: JOB_NAME,
      items: items("a", "b", "c"),
      getKey: idOf,
      work: async (item: Item): Promise<void> => {
        if (item.id === "b") {
          throw new Error("b is broken");
        }

        worked.push(item.id!);
      },
      onError: (item: Item, error: unknown): void => {
        failures.push(`${item.id}: ${(error as Error).message}`);
      },
    });

    expect(worked).toEqual(["a", "c"]);
    expect(failures).toEqual(["b: b is broken"]);
    expect(result).toEqual({
      total: 3,
      started: 3,
      failed: 1,
      stoppedAtDeadline: false,
    });
  });

  test("without onError, a failure is logged under the job's name", async () => {
    await JobRotation.forEach({
      jobName: JOB_NAME,
      items: items("a"),
      getKey: idOf,
      work: async (): Promise<void> => {
        throw new Error("unreachable host");
      },
    });

    expect(logger.error).toHaveBeenCalledWith(`${JOB_NAME}: unreachable host`);
  });

  test("an item that brought the worker down is passed over by the next run: the cursor moved before its work", async () => {
    // A crash, as the run sees it: b's work ends the run, and nothing after it runs.
    await expect(
      JobRotation.forEach({
        jobName: JOB_NAME,
        items: items("a", "b", "c"),
        getKey: idOf,
        work: async (item: Item): Promise<void> => {
          if (item.id === "b") {
            throw new Error("the worker went down");
          }
        },
        onError: (_item: Item, error: unknown): void => {
          throw error;
        },
      }),
    ).rejects.toThrow("the worker went down");

    expect(cursors.get(JOB_NAME)).toBe("b");

    const worked: Array<string> = [];

    await JobRotation.forEach({
      jobName: JOB_NAME,
      items: items("a", "b", "c"),
      getKey: idOf,
      work: async (item: Item): Promise<void> => {
        worked.push(item.id!);
      },
    });

    expect(worked).toEqual(["c", "a", "b"]);
  });

  test("where the last run was cannot be read: this run starts from the top and goes on", async () => {
    jest
      .spyOn(GlobalCache, "getString")
      .mockRejectedValue(new Error("Cache is not connected"));
    cursors.set(JOB_NAME, "a");
    const worked: Array<string> = [];

    const result: JobRotationResult = await JobRotation.forEach({
      jobName: JOB_NAME,
      items: items("b", "a"),
      getKey: idOf,
      work: async (item: Item): Promise<void> => {
        worked.push(item.id!);
      },
    });

    expect(worked).toEqual(["a", "b"]);
    expect(result.started).toBe(2);
    expect(logger.warn).toHaveBeenCalledWith(
      `${JOB_NAME}: where its last run stopped could not be read, so this run starts from the top: Cache is not connected`,
    );
  });

  test("where this run is cannot be kept: every item is worked all the same, and that is said once", async () => {
    jest
      .spyOn(GlobalCache, "setString")
      .mockRejectedValue(new Error("Cache is not connected"));
    const worked: Array<string> = [];

    const result: JobRotationResult = await JobRotation.forEach({
      jobName: JOB_NAME,
      items: items("a", "b", "c"),
      getKey: idOf,
      work: async (item: Item): Promise<void> => {
        worked.push(item.id!);
      },
    });

    expect(worked).toEqual(["a", "b", "c"]);
    expect(result.started).toBe(3);
    expect(logger.warn).toHaveBeenCalledTimes(1);
    expect(logger.warn).toHaveBeenCalledWith(
      `${JOB_NAME}: where this run is could not be kept, so the next run may start from the top: Cache is not connected`,
    );
  });

  test("with nothing to visit, nothing is read or kept", async () => {
    const result: JobRotationResult = await JobRotation.forEach({
      jobName: JOB_NAME,
      items: [],
      getKey: idOf,
      work: async (): Promise<void> => {
        return undefined;
      },
    });

    expect(result).toEqual({
      total: 0,
      started: 0,
      failed: 0,
      stoppedAtDeadline: false,
    });
    expect(calls).toEqual([]);
  });

  test("each job keeps its own place", async () => {
    cursors.set("Test:Other", "a");
    const worked: Array<string> = [];

    await JobRotation.forEach({
      jobName: JOB_NAME,
      items: items("a", "b"),
      getKey: idOf,
      work: async (item: Item): Promise<void> => {
        worked.push(item.id!);
      },
    });

    expect(worked).toEqual(["a", "b"]);
    expect(cursors.get("Test:Other")).toBe("a");
    expect(cursors.get(JOB_NAME)).toBe("b");
  });
});

describe("JobRotation.start, for a loop of the job's own", () => {
  test("a loop that `continue`s past items still moves the cursor, and stops at false", async () => {
    cursors.set(JOB_NAME, "a");
    const deadline: JobDeadline = new JobDeadline();
    const run: JobRotationRun<Item> = await JobRotation.start({
      jobName: JOB_NAME,
      items: items("a", "b", "c", "d"),
      getKey: idOf,
      deadline: deadline,
    });

    expect(
      run.items.map((item: Item): string => {
        return item.id!;
      }),
    ).toEqual(["b", "c", "d", "a"]);

    const worked: Array<string> = [];

    for (const item of run.items) {
      if (!(await run.begin(item))) {
        break;
      }

      if (item.id === "b") {
        continue;
      }

      worked.push(item.id!);
      deadline.end();
    }

    expect(worked).toEqual(["c"]);
    expect(cursors.get(JOB_NAME)).toBe("c");
    expect(run.finish()).toEqual({
      total: 4,
      started: 2,
      failed: 0,
      stoppedAtDeadline: true,
    });
  });
});

describe("a loop called without a job's run keeps no place", () => {
  test("goes through the items in the order given, and reads and keeps nothing", async () => {
    cursors.set(JOB_NAME, "b");
    const worked: Array<string> = [];

    const result: JobRotationResult = await JobRotation.forEach({
      jobName: JOB_NAME,
      items: items("c", "a", "b", "a", null),
      getKey: idOf,
      keepPlace: false,
      work: async (item: Item): Promise<void> => {
        worked.push(item.id!);
      },
    });

    expect(worked).toEqual(["c", "a", "b"]);
    expect(result).toEqual({
      total: 3,
      started: 3,
      failed: 0,
      stoppedAtDeadline: false,
    });
    expect(calls).toEqual([]);
    expect(cursors.get(JOB_NAME)).toBe("b");
  });

  test("still starts no item once a deadline it was given has passed", async () => {
    const deadline: JobDeadline = new JobDeadline();
    const worked: Array<string> = [];

    await JobRotation.forEach({
      jobName: JOB_NAME,
      items: items("c", "a", "b"),
      getKey: idOf,
      keepPlace: false,
      deadline: deadline,
      work: async (item: Item): Promise<void> => {
        worked.push(item.id!);
        deadline.end();
      },
    });

    expect(worked).toEqual(["c"]);
    expect(calls).toEqual([]);
  });

  test("keyedEntries keeps the order given, each key once", () => {
    expect(
      keyedEntries({
        items: items("c", null, "a", "c", "b"),
        getKey: idOf,
      }).map((entry: JobRotationEntry<Item>): string => {
        return entry.key;
      }),
    ).toEqual(["c", "a", "b"]);
  });
});
