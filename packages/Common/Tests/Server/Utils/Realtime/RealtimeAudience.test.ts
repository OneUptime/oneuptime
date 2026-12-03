import RealtimeAudience from "../../../../Server/Utils/Realtime/RealtimeAudience";
import RealtimeReaders, {
  RealtimeReaderIdentity,
} from "../../../../Server/Utils/Realtime/RealtimeReaders";
import {
  RealtimeReadAccess,
  RealtimeReader,
} from "../../../../Server/Utils/Realtime/RealtimeReadAccess";
import logger from "../../../../Server/Utils/Logger";
import {
  TopologyConcurrencyLimiter,
  TopologyRequestAbandonedError,
} from "../../../../Server/Utils/Topology/TopologyConcurrencyLimiter";
import DatabaseCommonInteractionProps from "../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import NotAuthenticatedException from "../../../../Types/Exception/NotAuthenticatedException";
import NotAuthorizedException from "../../../../Types/Exception/NotAuthorizedException";
import PaymentRequiredException from "../../../../Types/Exception/PaymentRequiredException";
import TooManyRequestsException from "../../../../Types/Exception/TooManyRequestsException";
import ObjectID from "../../../../Types/ObjectID";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

/*
 * Which of a batch's records each listener may read. Never throws: a
 * listener whose answer cannot be worked out reads none of them, so nobody
 * hears about a record nobody checked.
 */

const PROJECT: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const RECORD_A: string = "a0000000-0000-4000-8000-00000000000a";
const RECORD_B: string = "b0000000-0000-4000-8000-00000000000b";

function identity(userId: string): RealtimeReaderIdentity {
  return { userId: userId, isMasterAdmin: false };
}

function keyOf(userId: string): string {
  return RealtimeReaders.getKey(identity(userId), PROJECT);
}

// An access whose answers a test writes per person.
function accessWith(answers: {
  readsEveryRecord?: (userId: string) => Promise<boolean>;
  getReadableIds?: (
    userId: string,
    modelIds: Array<string>,
  ) => Promise<Array<string>>;
}): RealtimeReadAccess {
  return {
    readsEveryRecord: (reader: RealtimeReader): Promise<boolean> => {
      return (
        answers.readsEveryRecord ||
        (async (): Promise<boolean> => {
          return false;
        })
      )(reader.props.userId!.toString());
    },
    getReadableIds: (
      reader: RealtimeReader,
      modelIds: Array<ObjectID>,
    ): Promise<Array<string>> => {
      return (
        answers.getReadableIds ||
        (async (): Promise<Array<string>> => {
          return [];
        })
      )(
        reader.props.userId!.toString(),
        modelIds.map((id: ObjectID): string => {
          return id.toString();
        }),
      );
    },
  };
}

describe("RealtimeAudience.getReadableIds", () => {
  beforeEach(() => {
    RealtimeReaders.clear();
    jest
      .spyOn(RealtimeReaders, "buildProps")
      .mockImplementation(
        async (
          reader: RealtimeReaderIdentity,
          projectId: string,
        ): Promise<DatabaseCommonInteractionProps | null> => {
          return {
            userId: new ObjectID(reader.userId),
            tenantId: new ObjectID(projectId),
          };
        },
      );
  });

  afterEach(() => {
    jest.restoreAllMocks();
    RealtimeReaders.clear();
  });

  test("a reader of every record reads the whole batch without a read", async () => {
    const reads: Array<string> = [];
    const user: string = ObjectID.generate().toString();

    const readable: Map<
      string,
      Set<string>
    > = await RealtimeAudience.getReadableIds({
      tenantId: PROJECT,
      access: accessWith({
        readsEveryRecord: async (): Promise<boolean> => {
          return true;
        },
        getReadableIds: async (userId: string): Promise<Array<string>> => {
          reads.push(userId);
          return [];
        },
      }),
      readers: [identity(user)],
      modelIds: [RECORD_A, RECORD_B, RECORD_A],
    });

    expect(Array.from(readable.get(keyOf(user))!).sort()).toEqual([
      RECORD_A,
      RECORD_B,
    ]);
    expect(reads).toEqual([]);
  });

  test("anyone else reads what their read finds, asked once for the distinct records", async () => {
    const user: string = ObjectID.generate().toString();
    const asked: Array<Array<string>> = [];

    const readable: Map<
      string,
      Set<string>
    > = await RealtimeAudience.getReadableIds({
      tenantId: PROJECT,
      access: accessWith({
        getReadableIds: async (
          _userId: string,
          modelIds: Array<string>,
        ): Promise<Array<string>> => {
          asked.push(modelIds);
          return [RECORD_B];
        },
      }),
      readers: [identity(user), identity(user)],
      modelIds: [RECORD_A, RECORD_B, RECORD_B],
    });

    expect(asked).toEqual([[RECORD_A, RECORD_B]]);
    expect(Array.from(readable.get(keyOf(user))!)).toEqual([RECORD_B]);
  });

  test("an answer that names records it was not asked about only counts the ones asked", async () => {
    const user: string = ObjectID.generate().toString();
    const stranger: string = ObjectID.generate().toString();

    const readable: Map<
      string,
      Set<string>
    > = await RealtimeAudience.getReadableIds({
      tenantId: PROJECT,
      access: accessWith({
        getReadableIds: async (): Promise<Array<string>> => {
          return [RECORD_A.toUpperCase(), stranger];
        },
      }),
      readers: [identity(user)],
      modelIds: [RECORD_A],
    });

    expect(Array.from(readable.get(keyOf(user))!)).toEqual([RECORD_A]);
  });

  test("whether someone reads every record failing to be known: they are asked record by record", async () => {
    const user: string = ObjectID.generate().toString();

    const readable: Map<
      string,
      Set<string>
    > = await RealtimeAudience.getReadableIds({
      tenantId: PROJECT,
      access: accessWith({
        readsEveryRecord: async (): Promise<boolean> => {
          throw new Error("Could not work it out");
        },
        getReadableIds: async (): Promise<Array<string>> => {
          return [RECORD_A];
        },
      }),
      readers: [identity(user)],
      modelIds: [RECORD_A, RECORD_B],
    });

    expect(Array.from(readable.get(keyOf(user))!)).toEqual([RECORD_A]);
  });

  test.each([
    ["a refused read", new NotAuthorizedException("No")],
    ["an expired session", new NotAuthenticatedException("No")],
    ["a plan that does not include it", new PaymentRequiredException("No")],
  ])("%s reads nothing, quietly", async (_case: string, error: Error) => {
    const user: string = ObjectID.generate().toString();
    const logged: jest.SpyInstance = jest
      .spyOn(logger, "error")
      .mockImplementation((): void => {});

    const readable: Map<
      string,
      Set<string>
    > = await RealtimeAudience.getReadableIds({
      tenantId: PROJECT,
      access: accessWith({
        getReadableIds: async (): Promise<Array<string>> => {
          throw error;
        },
      }),
      readers: [identity(user)],
      modelIds: [RECORD_A],
    });

    expect(readable.get(keyOf(user))!.size).toBe(0);
    expect(logged).not.toHaveBeenCalled();
  });

  test("a full check queue reads nothing and says so", async () => {
    const user: string = ObjectID.generate().toString();
    const warned: jest.SpyInstance = jest
      .spyOn(logger, "warn")
      .mockImplementation((): void => {});

    const readable: Map<
      string,
      Set<string>
    > = await RealtimeAudience.getReadableIds({
      tenantId: PROJECT,
      access: accessWith({
        getReadableIds: async (): Promise<Array<string>> => {
          throw new TooManyRequestsException("Busy");
        },
      }),
      readers: [identity(user)],
      modelIds: [RECORD_A],
    });

    expect(readable.get(keyOf(user))!.size).toBe(0);
    expect(warned).toHaveBeenCalledTimes(1);
  });

  test("any other failure reads nothing and is logged as an error", async () => {
    const user: string = ObjectID.generate().toString();
    const logged: jest.SpyInstance = jest
      .spyOn(logger, "error")
      .mockImplementation((): void => {});

    const readable: Map<
      string,
      Set<string>
    > = await RealtimeAudience.getReadableIds({
      tenantId: PROJECT,
      access: accessWith({
        getReadableIds: async (): Promise<Array<string>> => {
          throw new Error("connection reset");
        },
      }),
      readers: [identity(user)],
      modelIds: [RECORD_A],
    });

    expect(readable.get(keyOf(user))!.size).toBe(0);
    expect(logged).toHaveBeenCalled();
  });

  test("someone who is no longer a member reads nothing, and their records are not read", async () => {
    const user: string = ObjectID.generate().toString();
    const reads: Array<string> = [];

    (RealtimeReaders.buildProps as unknown as jest.Mock).mockResolvedValue(
      null,
    );

    const readable: Map<
      string,
      Set<string>
    > = await RealtimeAudience.getReadableIds({
      tenantId: PROJECT,
      access: accessWith({
        readsEveryRecord: async (userId: string): Promise<boolean> => {
          reads.push(userId);
          return true;
        },
      }),
      readers: [identity(user)],
      modelIds: [RECORD_A],
    });

    expect(readable.get(keyOf(user))!.size).toBe(0);
    expect(reads).toEqual([]);
  });

  test(`at most READERS_AT_A_TIME people of a batch are worked out at once`, async () => {
    let inFlight: number = 0;
    let mostAtOnce: number = 0;

    const users: Array<string> = [];

    for (let i: number = 0; i < 12; i++) {
      users.push(ObjectID.generate().toString());
    }

    const readable: Map<
      string,
      Set<string>
    > = await RealtimeAudience.getReadableIds({
      tenantId: PROJECT,
      access: accessWith({
        getReadableIds: async (): Promise<Array<string>> => {
          inFlight++;
          mostAtOnce = Math.max(mostAtOnce, inFlight);
          await new Promise<void>((resolve: () => void) => {
            setTimeout(resolve, 5);
          });
          inFlight--;
          return [RECORD_A];
        },
      }),
      readers: users.map(identity),
      modelIds: [RECORD_A],
    });

    expect(readable.size).toBe(12);
    expect(mostAtOnce).toBeLessThanOrEqual(RealtimeAudience.READERS_AT_A_TIME);
    expect(mostAtOnce).toBeGreaterThan(1);
  });

  test("an empty batch reads nothing for anyone", async () => {
    const user: string = ObjectID.generate().toString();
    const reads: Array<string> = [];

    const readable: Map<
      string,
      Set<string>
    > = await RealtimeAudience.getReadableIds({
      tenantId: PROJECT,
      access: accessWith({
        readsEveryRecord: async (userId: string): Promise<boolean> => {
          reads.push(userId);
          return true;
        },
      }),
      readers: [identity(user)],
      modelIds: [],
    });

    expect(readable.get(keyOf(user))!.size).toBe(0);
    expect(reads).toEqual([]);
  });

  test("a read takes a slot of the read limits; an answer from what the access already knows does not", async () => {
    const slots: jest.SpyInstance = jest.spyOn(
      TopologyConcurrencyLimiter.prototype,
      "run",
    );
    const user: string = ObjectID.generate().toString();

    const reads: RealtimeReadAccess = accessWith({
      getReadableIds: async (): Promise<Array<string>> => {
        return [RECORD_A];
      },
    });

    await RealtimeAudience.getReadableIds({
      tenantId: PROJECT,
      access: reads,
      readers: [identity(user)],
      modelIds: [RECORD_A],
    });

    expect(slots).toHaveBeenCalledTimes(1);

    const readable: Map<
      string,
      Set<string>
    > = await RealtimeAudience.getReadableIds({
      tenantId: PROJECT,
      access: { ...reads, answersWithoutReading: true },
      readers: [identity(user)],
      modelIds: [RECORD_A],
    });

    expect(slots).toHaveBeenCalledTimes(1);
    expect(Array.from(readable.get(keyOf(user))!)).toEqual([RECORD_A]);
  });

  test("an answer from memory is given even when every read slot is taken", async () => {
    const user: string = ObjectID.generate().toString();
    jest
      .spyOn(TopologyConcurrencyLimiter.prototype, "run")
      .mockRejectedValue(new TooManyRequestsException("Busy"));
    jest.spyOn(logger, "warn").mockImplementation((): void => {});

    const answers: RealtimeReadAccess = accessWith({
      getReadableIds: async (): Promise<Array<string>> => {
        return [RECORD_A];
      },
    });

    const refused: Map<
      string,
      Set<string>
    > = await RealtimeAudience.getReadableIds({
      tenantId: PROJECT,
      access: answers,
      readers: [identity(user)],
      modelIds: [RECORD_A],
    });

    const answered: Map<
      string,
      Set<string>
    > = await RealtimeAudience.getReadableIds({
      tenantId: PROJECT,
      access: { ...answers, answersWithoutReading: true },
      readers: [identity(user)],
      modelIds: [RECORD_A],
    });

    expect(refused.get(keyOf(user))!.size).toBe(0);
    expect(Array.from(answered.get(keyOf(user))!)).toEqual([RECORD_A]);
  });

  test("onlyFor picks who is asked: the others read none of the records, and nothing is read for them", async () => {
    const asked: string = ObjectID.generate().toString();
    const skipped: string = ObjectID.generate().toString();
    const questions: Array<string> = [];

    const readable: Map<
      string,
      Set<string>
    > = await RealtimeAudience.getReadableIds({
      tenantId: PROJECT,
      access: accessWith({
        readsEveryRecord: async (userId: string): Promise<boolean> => {
          questions.push(`every:${userId}`);
          return false;
        },
        getReadableIds: async (userId: string): Promise<Array<string>> => {
          questions.push(`read:${userId}`);
          return [RECORD_A];
        },
      }),
      readers: [identity(asked), identity(skipped)],
      modelIds: [RECORD_A],
      onlyFor: async (reader: RealtimeReader): Promise<boolean> => {
        return reader.props.userId!.toString() === asked;
      },
    });

    expect(Array.from(readable.get(keyOf(asked))!)).toEqual([RECORD_A]);
    expect(readable.get(keyOf(skipped))!.size).toBe(0);
    expect(questions).toEqual([`every:${asked}`, `read:${asked}`]);
  });

  test("onlyFor that fails asks nobody", async () => {
    const user: string = ObjectID.generate().toString();

    const readable: Map<
      string,
      Set<string>
    > = await RealtimeAudience.getReadableIds({
      tenantId: PROJECT,
      access: accessWith({
        readsEveryRecord: async (): Promise<boolean> => {
          return true;
        },
      }),
      readers: [identity(user)],
      modelIds: [RECORD_A],
      onlyFor: async (): Promise<boolean> => {
        throw new Error("Could not tell");
      },
    });

    expect(readable.get(keyOf(user))!.size).toBe(0);
  });

  test("past the deadline nobody more is worked out, and no read starts", async () => {
    const users: Array<string> = [];

    for (let i: number = 0; i < 6; i++) {
      users.push(ObjectID.generate().toString());
    }

    const reads: Array<string> = [];

    const readable: Map<
      string,
      Set<string>
    > = await RealtimeAudience.getReadableIds({
      tenantId: PROJECT,
      access: accessWith({
        getReadableIds: async (userId: string): Promise<Array<string>> => {
          reads.push(userId);
          return [RECORD_A];
        },
      }),
      readers: users.map(identity),
      modelIds: [RECORD_A],
      deadlineMs: Date.now() - 1,
    });

    expect(reads).toEqual([]);
    expect(
      Array.from(readable.values()).every((ids: Set<string>): boolean => {
        return ids.size === 0;
      }),
    ).toBe(true);
  });

  test("at the deadline a read still waiting for a slot gives its place up, quietly", async () => {
    const user: string = ObjectID.generate().toString();
    const reads: Array<string> = [];
    const signals: Array<AbortSignal | undefined> = [];
    const logged: jest.SpyInstance = jest
      .spyOn(logger, "error")
      .mockImplementation((): void => {});

    // Every slot is taken: the read waits until it is given up.
    jest
      .spyOn(TopologyConcurrencyLimiter.prototype, "run")
      .mockImplementation(
        <T>(
          _projectId: string,
          _work: () => Promise<T>,
          signal?: AbortSignal,
        ): Promise<T> => {
          signals.push(signal);

          return new Promise<T>(
            (_resolve: (value: T) => void, reject: (err: Error) => void) => {
              signal?.addEventListener("abort", (): void => {
                reject(new TopologyRequestAbandonedError());
              });
            },
          );
        },
      );

    const startedAt: number = Date.now();

    const readable: Map<
      string,
      Set<string>
    > = await RealtimeAudience.getReadableIds({
      tenantId: PROJECT,
      access: accessWith({
        getReadableIds: async (userId: string): Promise<Array<string>> => {
          reads.push(userId);
          return [RECORD_A];
        },
      }),
      readers: [identity(user)],
      modelIds: [RECORD_A],
      deadlineMs: Date.now() + 30,
    });

    expect(Date.now() - startedAt).toBeLessThan(2000);
    expect(signals).toHaveLength(1);
    expect(signals[0]?.aborted).toBe(true);
    expect(reads).toEqual([]);
    expect(readable.get(keyOf(user))!.size).toBe(0);
    expect(logged).not.toHaveBeenCalled();
  });

  test("without a deadline a read waits as the read limits let it", async () => {
    const user: string = ObjectID.generate().toString();
    const signals: Array<AbortSignal | undefined> = [];

    jest
      .spyOn(TopologyConcurrencyLimiter.prototype, "run")
      .mockImplementation(
        async <T>(
          _projectId: string,
          work: () => Promise<T>,
          signal?: AbortSignal,
        ): Promise<T> => {
          signals.push(signal);
          return await work();
        },
      );

    await RealtimeAudience.getReadableIds({
      tenantId: PROJECT,
      access: accessWith({
        getReadableIds: async (): Promise<Array<string>> => {
          return [RECORD_A];
        },
      }),
      readers: [identity(user)],
      modelIds: [RECORD_A],
    });

    expect(signals).toEqual([undefined]);
  });

  test("a read whose slot comes only after the deadline is not made", async () => {
    const user: string = ObjectID.generate().toString();
    const reads: Array<string> = [];
    const deadlineMs: number = Date.now() + 60_000;

    // The slot is granted once the deadline has passed.
    jest
      .spyOn(TopologyConcurrencyLimiter.prototype, "run")
      .mockImplementation(
        async <T>(_projectId: string, work: () => Promise<T>): Promise<T> => {
          jest.spyOn(Date, "now").mockReturnValue(deadlineMs + 1);
          return await work();
        },
      );

    const readable: Map<
      string,
      Set<string>
    > = await RealtimeAudience.getReadableIds({
      tenantId: PROJECT,
      access: accessWith({
        getReadableIds: async (userId: string): Promise<Array<string>> => {
          reads.push(userId);
          return [RECORD_A];
        },
      }),
      readers: [identity(user)],
      modelIds: [RECORD_A],
      deadlineMs: deadlineMs,
    });

    expect(reads).toEqual([]);
    expect(readable.get(keyOf(user))!.size).toBe(0);
  });
});

/*
 * An answer kept with the reader (#12169): a postmortem's room asks about
 * its incident at every delivery, up to 25 times a second, so each
 * person's answer is read once while their reader lives - 30 seconds, or
 * until their permissions change - and only an answer a read gave is kept.
 */
describe("RealtimeAudience.getReadableIds, kept with the reader", () => {
  const user: string = "c3333333-3333-4333-8333-33333333333c";

  let reads: Array<Array<string>>;
  let access: RealtimeReadAccess;

  const ask: (
    modelIds: Array<string>,
    rememberAs?: string,
    deadlineMs?: number,
  ) => Promise<Array<string>> = async (
    modelIds: Array<string>,
    rememberAs: string = "test-read",
    deadlineMs?: number,
  ): Promise<Array<string>> => {
    const readable: Map<
      string,
      Set<string>
    > = await RealtimeAudience.getReadableIds({
      tenantId: PROJECT,
      access: access,
      readers: [identity(user)],
      modelIds: modelIds,
      deadlineMs: deadlineMs,
      rememberAs: rememberAs,
    });

    return Array.from(readable.get(keyOf(user)) || []).sort();
  };

  beforeEach(() => {
    RealtimeReaders.clear();
    reads = [];
    access = accessWith({
      getReadableIds: async (
        _userId: string,
        modelIds: Array<string>,
      ): Promise<Array<string>> => {
        reads.push(modelIds);
        return modelIds;
      },
    });

    jest
      .spyOn(RealtimeReaders, "buildProps")
      .mockImplementation(
        async (
          reader: RealtimeReaderIdentity,
          projectId: string,
        ): Promise<DatabaseCommonInteractionProps | null> => {
          return {
            userId: new ObjectID(reader.userId),
            tenantId: new ObjectID(projectId),
          };
        },
      );
  });

  afterEach(() => {
    jest.restoreAllMocks();
    RealtimeReaders.clear();
  });

  test("each person's answer is read once while their reader lives, and a kept answer takes no read slot", async () => {
    const slots: jest.SpyInstance = jest.spyOn(
      TopologyConcurrencyLimiter.prototype,
      "run",
    );

    for (let delivery: number = 0; delivery < 25; delivery++) {
      expect(await ask([RECORD_A])).toEqual([RECORD_A]);
    }

    expect(reads).toEqual([[RECORD_A]]);
    expect(slots).toHaveBeenCalledTimes(1);
  });

  test("kept per records and per name: other records, or another name, are read", async () => {
    await ask([RECORD_A]);
    await ask([RECORD_B]);
    await ask([RECORD_A], "another-read");
    await ask([RECORD_A]);
    await ask([RECORD_B, RECORD_A]);
    await ask([RECORD_A, RECORD_B]);

    expect(reads).toEqual([
      [RECORD_A],
      [RECORD_B],
      [RECORD_A],
      [RECORD_B, RECORD_A],
    ]);
  });

  test("without a name, every ask reads, as before", async () => {
    await ask([RECORD_A], "");
    await ask([RECORD_A], "");

    expect(reads).toHaveLength(2);
  });

  test("an answer that failed, was refused, or found the read queue full is not kept: the next ask reads again", async () => {
    const failures: Array<Error> = [
      new Error("The database went away."),
      new NotAuthorizedException("Not allowed."),
    ];

    access = accessWith({
      getReadableIds: async (
        _userId: string,
        modelIds: Array<string>,
      ): Promise<Array<string>> => {
        reads.push(modelIds);

        const failure: Error | undefined = failures.shift();

        if (failure) {
          throw failure;
        }

        return modelIds;
      },
    });

    for (const level of ["debug", "warn", "error"] as const) {
      jest.spyOn(logger, level).mockImplementation((() => {
        return undefined;
      }) as never);
    }

    expect(await ask([RECORD_A])).toEqual([]);
    expect(await ask([RECORD_A])).toEqual([]);

    jest
      .spyOn(TopologyConcurrencyLimiter.prototype, "run")
      .mockRejectedValueOnce(new TooManyRequestsException("Busy") as never);

    expect(await ask([RECORD_A])).toEqual([]);

    // Answered at last, and from then on kept.
    expect(await ask([RECORD_A])).toEqual([RECORD_A]);
    expect(await ask([RECORD_A])).toEqual([RECORD_A]);

    expect(reads).toHaveLength(3);
  });

  test("a read whose slot comes only after the deadline is not made, and nothing is kept for it", async () => {
    const realNow: number = Date.now();
    const deadlineMs: number = realNow + 60_000;

    jest
      .spyOn(TopologyConcurrencyLimiter.prototype, "run")
      .mockImplementationOnce(
        async <T>(_projectId: string, work: () => Promise<T>): Promise<T> => {
          jest.spyOn(Date, "now").mockReturnValue(deadlineMs + 1);
          return await work();
        },
      );

    expect(await ask([RECORD_A], "test-read", deadlineMs)).toEqual([]);
    expect(reads).toEqual([]);

    // Asked again in time, the read is made: nothing was kept for the one not made.
    jest.spyOn(Date, "now").mockReturnValue(realNow);
    expect(await ask([RECORD_A])).toEqual([RECORD_A]);
    expect(reads).toEqual([[RECORD_A]]);
  });

  test("a person whose permissions change is read again: their kept answers go with their reader", async () => {
    await ask([RECORD_A]);
    RealtimeReaders.forgetUser(user, PROJECT);
    await ask([RECORD_A]);

    expect(reads).toHaveLength(2);
  });

  test("a reader 30 seconds old is read again", async () => {
    const now: number = Date.now();
    const clock: jest.SpyInstance = jest
      .spyOn(Date, "now")
      .mockReturnValue(now);

    await ask([RECORD_A]);

    clock.mockReturnValue(now + RealtimeReaders.ENTRY_TTL_IN_MS - 1);
    await ask([RECORD_A]);
    expect(reads).toHaveLength(1);

    clock.mockReturnValue(now + RealtimeReaders.ENTRY_TTL_IN_MS + 1);
    await ask([RECORD_A]);
    expect(reads).toHaveLength(2);
  });
});
