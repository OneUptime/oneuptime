import logger from "../../../Server/Utils/Logger";
import SharedReads, {
  PEOPLE_PER_READ,
  SharedReadsPass,
} from "../../../Server/Utils/SharedReads";
import ObjectID from "../../../Types/ObjectID";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import type { Mock, SpyInstance } from "jest-mock";

/*
 * A pass that shares its reads (#12332): the people one on-call level pages
 * are told alike what the record affects, and it is read once for the
 * level, not once a person.
 */

// A read, as once() is handed it.
type ReadFunction = () => Promise<string>;

interface Deferred<T> {
  promise: Promise<T>;
  resolve: (value: T) => void;
  reject: (error: Error) => void;
}

function deferred<T>(): Deferred<T> {
  let resolve!: (value: T) => void;
  let reject!: (error: Error) => void;
  const promise: Promise<T> = new Promise<T>(
    (onResolve: (value: T) => void, onReject: (error: Error) => void): void => {
      resolve = onResolve;
      reject = onReject;
    },
  );

  return { promise, resolve, reject };
}

function counter(answer: string = "the answer"): Mock<ReadFunction> {
  return jest.fn<ReadFunction>(async (): Promise<string> => {
    return answer;
  });
}

describe("SharedReads", () => {
  test("outside a pass, every read reads", async () => {
    const read: Mock<ReadFunction> = counter();

    expect(SharedReads.isSharing()).toBe(false);
    expect(await SharedReads.once("key", read)).toBe("the answer");
    expect(await SharedReads.once("key", read)).toBe("the answer");
    expect(read).toHaveBeenCalledTimes(2);
  });

  test("inside a pass, a key is read once and its answer handed to every later reader", async () => {
    const read: Mock<ReadFunction> = counter();
    const answers: Array<string> = [];

    await SharedReads.share(async (): Promise<void> => {
      expect(SharedReads.isSharing()).toBe(true);

      for (let person: number = 0; person < 10; person++) {
        answers.push(await SharedReads.once("key", read));
      }
    });

    expect(read).toHaveBeenCalledTimes(1);
    expect(answers).toEqual(new Array<string>(10).fill("the answer"));
  });

  test("the answer is handed over as it is - the same object to every reader", async () => {
    const list: Array<string> = ["web-01"];

    await SharedReads.share(async (): Promise<void> => {
      const first: Array<string> = await SharedReads.once(
        "key",
        async (): Promise<Array<string>> => {
          return list;
        },
      );
      const second: Array<string> = await SharedReads.once(
        "key",
        async (): Promise<Array<string>> => {
          return ["never read"];
        },
      );

      expect(first).toBe(list);
      expect(second).toBe(list);
    });
  });

  test("each key is a read of its own", async () => {
    const first: Mock<ReadFunction> = counter("first");
    const second: Mock<ReadFunction> = counter("second");

    await SharedReads.share(async (): Promise<void> => {
      expect(await SharedReads.once("first", first)).toBe("first");
      expect(await SharedReads.once("second", second)).toBe("second");
      expect(await SharedReads.once("first", second)).toBe("first");
    });

    expect(first).toHaveBeenCalledTimes(1);
    expect(second).toHaveBeenCalledTimes(1);
  });

  test("readers at the same moment wait for the read already under way", async () => {
    const answer: Deferred<string> = deferred<string>();
    const read: Mock<ReadFunction> = jest.fn<ReadFunction>(
      (): Promise<string> => {
        return answer.promise;
      },
    );

    const answers: Promise<Array<string>> = SharedReads.share(
      (): Promise<Array<string>> => {
        return Promise.all([
          SharedReads.once("key", read),
          SharedReads.once("key", read),
          SharedReads.once("key", read),
        ]);
      },
    );

    answer.resolve("read once");

    expect(await answers).toEqual(["read once", "read once", "read once"]);
    expect(read).toHaveBeenCalledTimes(1);
  });

  test("a read that fails fails its readers of the moment, and is forgotten: the next reader reads again", async () => {
    const failure: Deferred<string> = deferred<string>();
    const read: Mock<ReadFunction> = jest
      .fn((): Promise<string> => {
        return Promise.resolve("read again");
      })
      .mockImplementationOnce((): Promise<string> => {
        return failure.promise;
      });

    await SharedReads.share(async (): Promise<void> => {
      const waiting: Array<Promise<string>> = [
        SharedReads.once("key", read),
        SharedReads.once("key", read),
      ];

      failure.reject(new Error("connection reset"));

      for (const reader of waiting) {
        await expect(reader).rejects.toThrow("connection reset");
      }

      expect(await SharedReads.once("key", read)).toBe("read again");
      expect(await SharedReads.once("key", read)).toBe("read again");
    });

    expect(read).toHaveBeenCalledTimes(2);
  });

  test("a read that throws before it returns a promise is a failed read, forgotten too", async () => {
    let calls: number = 0;
    const read: () => Promise<string> = (): Promise<string> => {
      calls++;

      if (calls === 1) {
        throw new Error("thrown at once");
      }

      return Promise.resolve("read again");
    };

    await SharedReads.share(async (): Promise<void> => {
      await expect(SharedReads.once("key", read)).rejects.toThrow(
        "thrown at once",
      );
      expect(await SharedReads.once("key", read)).toBe("read again");
    });

    expect(calls).toBe(2);
  });

  test("a failed read nobody waits for is not an unhandled rejection", async () => {
    const unhandled: Array<unknown> = [];
    const onUnhandled: (reason: unknown) => void = (reason: unknown): void => {
      unhandled.push(reason);
    };

    process.on("unhandledRejection", onUnhandled);

    try {
      await SharedReads.share(async (): Promise<void> => {
        void SharedReads.once("key", async (): Promise<string> => {
          throw new Error("nobody waits");
        }).catch((): void => {
          // The caller's own promise is handled: only the kept one is tested.
        });

        await new Promise<void>((resolve: () => void): void => {
          setTimeout(resolve, 10);
        });
      });
    } finally {
      process.off("unhandledRejection", onUnhandled);
    }

    expect(unhandled).toEqual([]);
  });

  test("a pass inside a pass is the same pass", async () => {
    const read: Mock<ReadFunction> = counter();

    await SharedReads.share(async (): Promise<void> => {
      await SharedReads.once("key", read);

      await SharedReads.share(async (): Promise<void> => {
        await SharedReads.once("key", read);
      });

      await SharedReads.once("key", read);
    });

    expect(read).toHaveBeenCalledTimes(1);
  });

  test("passes share nothing with each other, one after another or at the same time", async () => {
    const read: Mock<ReadFunction> = counter();

    await SharedReads.share(async (): Promise<void> => {
      await SharedReads.once("key", read);
    });
    await SharedReads.share(async (): Promise<void> => {
      await SharedReads.once("key", read);
    });

    expect(read).toHaveBeenCalledTimes(2);

    await Promise.all([
      SharedReads.share(async (): Promise<void> => {
        await SharedReads.once("key", read);
        await SharedReads.once("key", read);
      }),
      SharedReads.share(async (): Promise<void> => {
        await SharedReads.once("key", read);
        await SharedReads.once("key", read);
      }),
    ]);

    expect(read).toHaveBeenCalledTimes(4);
  });

  test("the pass reaches what it starts without waiting for, and ends with it for everything after", async () => {
    const read: Mock<ReadFunction> = counter();
    const later: Deferred<void> = deferred<void>();
    let startedInThePass: Promise<string> | undefined;

    await SharedReads.share(async (): Promise<void> => {
      await SharedReads.once("key", read);

      // Sent without waiting for it, as a page's message may be.
      startedInThePass = later.promise.then((): Promise<string> => {
        return SharedReads.once("key", read);
      });
    });

    later.resolve();
    await startedInThePass;
    expect(read).toHaveBeenCalledTimes(1);

    // After the pass, outside any.
    expect(SharedReads.isSharing()).toBe(false);
    await SharedReads.once("key", read);
    expect(read).toHaveBeenCalledTimes(2);
  });

  test("the pass's own answer and failure are its caller's", async () => {
    expect(
      await SharedReads.share(async (): Promise<number> => {
        return 42;
      }),
    ).toBe(42);

    await expect(
      SharedReads.share(async (): Promise<void> => {
        throw new Error("the level could not page");
      }),
    ).rejects.toThrow("the level could not page");

    expect(SharedReads.isSharing()).toBe(false);
  });
});

/*
 * A pass that names everybody its messages go to (#12334): the owners a
 * notification is told to one after another. What each owner's messages
 * read of them - their setting, their emails, their devices - is read once
 * for all of them, each handed their part.
 */

// A read for everybody, as forPerson() is handed it.
type ReadForPeople = (
  userIds: Array<string>,
) => Promise<Map<string, string> | undefined>;

// Each person's part: their id, upper-cased, as a read for them would answer.
function readForPeople(): Mock<ReadForPeople> {
  return jest.fn<ReadForPeople>(
    async (userIds: Array<string>): Promise<Map<string, string>> => {
      return new Map<string, string>(
        userIds
          .filter((userId: string): boolean => {
            return userId !== "nobody's";
          })
          .map((userId: string): [string, string] => {
            return [userId, `${userId.toUpperCase()}'s`];
          }),
      );
    },
  );
}

// One person's own read.
function readForOne(answer: string): Mock<ReadFunction> {
  return jest.fn<ReadFunction>(async (): Promise<string> => {
    return answer;
  });
}

describe("SharedReads, a pass that names its people", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  async function partOf(
    userId: { toString: () => string },
    forPeople: Mock<ReadForPeople>,
    forOne: Mock<ReadFunction> = readForOne("their own"),
    key: string = "key",
  ): Promise<string> {
    return await SharedReads.forPerson<string>({
      key: key,
      userId: userId,
      readForPeople: forPeople,
      readForOne: forOne,
      nobody: "nothing of theirs",
    });
  }

  test("a pass entered again and again is one pass: what one entry read, the next is handed", async () => {
    const pass: SharedReadsPass = SharedReads.newPass({ people: [] });
    const read: Mock<ReadFunction> = counter();

    expect(
      await pass.run((): Promise<string> => {
        return SharedReads.once("key", read);
      }),
    ).toBe("the answer");
    expect(
      await pass.run((): Promise<string> => {
        return SharedReads.once("key", read);
      }),
    ).toBe("the answer");

    expect(read).toHaveBeenCalledTimes(1);
    expect(SharedReads.isSharing()).toBe(false);
  });

  test("two passes share nothing", async () => {
    const read: Mock<ReadFunction> = counter();

    for (const pass of [
      SharedReads.newPass({ people: ["a"] }),
      SharedReads.newPass({ people: ["a"] }),
    ]) {
      await pass.run((): Promise<string> => {
        return SharedReads.once("key", read);
      });
    }

    expect(read).toHaveBeenCalledTimes(2);
  });

  test("outside a pass, each reads their own, as before", async () => {
    const forPeople: Mock<ReadForPeople> = readForPeople();
    const forOne: Mock<ReadFunction> = readForOne("their own");

    expect(await partOf("a", forPeople, forOne)).toBe("their own");
    expect(await partOf("a", forPeople, forOne)).toBe("their own");

    expect(forOne).toHaveBeenCalledTimes(2);
    expect(forPeople).not.toHaveBeenCalled();
  });

  test("inside a pass that names them, read once for everybody it names, each handed their part", async () => {
    const forPeople: Mock<ReadForPeople> = readForPeople();
    const forOne: Mock<ReadFunction> = readForOne("their own");
    const pass: SharedReadsPass = SharedReads.newPass({
      people: ["a", "b", "c"],
    });

    // One owner after another, as a delivery tells them.
    const parts: Array<string> = [];

    for (const person of ["a", "b", "c"]) {
      parts.push(
        await pass.run((): Promise<string> => {
          return partOf(person, forPeople, forOne);
        }),
      );
    }

    expect(parts).toEqual(["A's", "B's", "C's"]);
    expect(forPeople).toHaveBeenCalledTimes(1);
    expect(forPeople).toHaveBeenCalledWith(["a", "b", "c"]);
    expect(forOne).not.toHaveBeenCalled();
  });

  test("somebody the read for everybody holds nothing of is handed `nobody`, as their own read would find nothing", async () => {
    const forPeople: Mock<ReadForPeople> = readForPeople();
    const forOne: Mock<ReadFunction> = readForOne("their own");

    await SharedReads.newPass({ people: ["a", "nobody's"] }).run(
      async (): Promise<void> => {
        expect(await partOf("nobody's", forPeople, forOne)).toBe(
          "nothing of theirs",
        );
        expect(await partOf("a", forPeople, forOne)).toBe("A's");
      },
    );

    expect(forPeople).toHaveBeenCalledTimes(1);
    expect(forOne).not.toHaveBeenCalled();
  });

  test("people are named once each, lower-cased, ids or strings alike, and found whatever their case", async () => {
    const id: ObjectID = new ObjectID("A0000000-0000-4000-8000-00000000000A");
    const forPeople: Mock<ReadForPeople> = readForPeople();

    await SharedReads.newPass({ people: [id, "B", "b", "", id] }).run(
      async (): Promise<void> => {
        expect(await partOf(id, forPeople)).toBe(
          "A0000000-0000-4000-8000-00000000000A's",
        );
        expect(await partOf("b", forPeople)).toBe("B's");
        expect(await partOf("B", forPeople)).toBe("B's");
      },
    );

    expect(forPeople).toHaveBeenCalledTimes(1);
    expect(forPeople).toHaveBeenCalledWith([
      "a0000000-0000-4000-8000-00000000000a",
      "b",
    ]);
  });

  test("a person given without an id - a user row without one - is nobody the pass names (#12603)", async () => {
    const forPeople: Mock<ReadForPeople> = readForPeople();

    await SharedReads.newPass({
      people: [null, "a", undefined, "b"],
    }).run(async (): Promise<void> => {
      expect(await partOf("a", forPeople)).toBe("A's");
      expect(await partOf("b", forPeople)).toBe("B's");
    });

    expect(forPeople).toHaveBeenCalledTimes(1);
    expect(forPeople).toHaveBeenCalledWith(["a", "b"]);
  });

  test("a part keyed in another case is found all the same", async () => {
    await SharedReads.newPass({ people: ["a"] }).run(
      async (): Promise<void> => {
        expect(
          await SharedReads.forPerson<string>({
            key: "key",
            userId: "a",
            readForPeople: async (): Promise<Map<string, string>> => {
              return new Map<string, string>([["A", "A's"]]);
            },
            readForOne: readForOne("their own"),
            nobody: "nothing of theirs",
          }),
        ).toBe("A's");
      },
    );
  });

  test("somebody the pass does not name reads their own, and the people it names still read once", async () => {
    const forPeople: Mock<ReadForPeople> = readForPeople();
    const forOne: Mock<ReadFunction> = readForOne("the stranger's own");

    await SharedReads.newPass({ people: ["a", "b"] }).run(
      async (): Promise<void> => {
        expect(await partOf("stranger", forPeople, forOne)).toBe(
          "the stranger's own",
        );
        expect(await partOf("a", forPeople, forOne)).toBe("A's");
        expect(await partOf("b", forPeople, forOne)).toBe("B's");
      },
    );

    expect(forOne).toHaveBeenCalledTimes(1);
    expect(forPeople).toHaveBeenCalledTimes(1);
    expect(forPeople).toHaveBeenCalledWith(["a", "b"]);
  });

  test("a pass that names nobody - a level's - leaves everybody to read their own", async () => {
    const forPeople: Mock<ReadForPeople> = readForPeople();
    const forOne: Mock<ReadFunction> = readForOne("their own");

    await SharedReads.share(async (): Promise<void> => {
      expect(await partOf("a", forPeople, forOne)).toBe("their own");
      expect(await partOf("b", forPeople, forOne)).toBe("their own");
    });

    expect(forOne).toHaveBeenCalledTimes(2);
    expect(forPeople).not.toHaveBeenCalled();
  });

  test("more people than one read holds are read in parts of PEOPLE_PER_READ, and every part is handed out", async () => {
    const people: Array<string> = Array.from(
      { length: PEOPLE_PER_READ * 2 + 1 },
      (_value: unknown, index: number): string => {
        return `person-${index}`;
      },
    );
    const forPeople: Mock<ReadForPeople> = readForPeople();

    await SharedReads.newPass({ people: people }).run(
      async (): Promise<void> => {
        expect(await partOf("person-0", forPeople)).toBe("PERSON-0's");
        expect(await partOf(`person-${PEOPLE_PER_READ}`, forPeople)).toBe(
          `PERSON-${PEOPLE_PER_READ}'s`,
        );
        expect(await partOf(`person-${PEOPLE_PER_READ * 2}`, forPeople)).toBe(
          `PERSON-${PEOPLE_PER_READ * 2}'s`,
        );
      },
    );

    expect(
      forPeople.mock.calls.map((call: [Array<string>]): number => {
        return call[0].length;
      }),
    ).toEqual([PEOPLE_PER_READ, PEOPLE_PER_READ, 1]);
    expect(
      forPeople.mock.calls.flatMap((call: [Array<string>]): Array<string> => {
        return call[0];
      }),
    ).toEqual(people);
  });

  test("a read for everybody that fails: each reads their own, it is logged, and it is not tried again in the pass", async () => {
    const warned: SpyInstance<typeof logger.warn> = jest
      .spyOn(logger, "warn")
      .mockImplementation((): void => {});
    const forPeople: Mock<ReadForPeople> = jest.fn<ReadForPeople>(
      async (): Promise<Map<string, string>> => {
        throw new Error("canceling statement due to statement timeout");
      },
    );
    const forOne: Mock<ReadFunction> = readForOne("their own");

    await SharedReads.newPass({ people: ["a", "b", "c"] }).run(
      async (): Promise<void> => {
        for (const person of ["a", "b", "c"]) {
          expect(await partOf(person, forPeople, forOne)).toBe("their own");
        }
      },
    );

    expect(forPeople).toHaveBeenCalledTimes(1);
    expect(forOne).toHaveBeenCalledTimes(3);
    expect(warned).toHaveBeenCalledTimes(1);
    expect(String(warned.mock.calls[0]![0])).toContain(
      "Could not read key for 3 people at once, so each reads their own",
    );
    expect(String(warned.mock.calls[0]![0])).toContain(
      "canceling statement due to statement timeout",
    );
  });

  test("a read for everybody that cannot hold them all answers undefined: each reads their own, and it is not tried again", async () => {
    const forPeople: Mock<ReadForPeople> = jest.fn<ReadForPeople>(
      async (): Promise<undefined> => {
        return undefined;
      },
    );
    const forOne: Mock<ReadFunction> = readForOne("their own");

    await SharedReads.newPass({ people: ["a", "b"] }).run(
      async (): Promise<void> => {
        expect(await partOf("a", forPeople, forOne)).toBe("their own");
        expect(await partOf("b", forPeople, forOne)).toBe("their own");
      },
    );

    expect(forPeople).toHaveBeenCalledTimes(1);
    expect(forOne).toHaveBeenCalledTimes(2);
  });

  test("one part that cannot hold its people leaves everybody to read their own, the later parts unread", async () => {
    const people: Array<string> = Array.from(
      { length: PEOPLE_PER_READ * 3 },
      (_value: unknown, index: number): string => {
        return `person-${index}`;
      },
    );
    const forPeople: Mock<ReadForPeople> = readForPeople();

    forPeople.mockImplementationOnce(
      async (userIds: Array<string>): Promise<Map<string, string>> => {
        return new Map<string, string>([[userIds[0]!, "a first part"]]);
      },
    );
    forPeople.mockImplementationOnce(async (): Promise<undefined> => {
      return undefined;
    });

    const forOne: Mock<ReadFunction> = readForOne("their own");

    await SharedReads.newPass({ people: people }).run(
      async (): Promise<void> => {
        expect(await partOf("person-0", forPeople, forOne)).toBe("their own");
      },
    );

    expect(forPeople).toHaveBeenCalledTimes(2);
    expect(forOne).toHaveBeenCalledTimes(1);
  });

  test("people asking at the same moment wait for the one read for everybody", async () => {
    const answer: Deferred<Map<string, string>> =
      deferred<Map<string, string>>();
    const forPeople: Mock<ReadForPeople> = jest.fn<ReadForPeople>(
      (): Promise<Map<string, string>> => {
        return answer.promise;
      },
    );

    const parts: Promise<Array<string>> = SharedReads.newPass({
      people: ["a", "b", "c"],
    }).run((): Promise<Array<string>> => {
      return Promise.all([
        partOf("a", forPeople),
        partOf("b", forPeople),
        partOf("c", forPeople),
      ]);
    });

    answer.resolve(
      new Map<string, string>([
        ["a", "A's"],
        ["b", "B's"],
        ["c", "C's"],
      ]),
    );

    expect(await parts).toEqual(["A's", "B's", "C's"]);
    expect(forPeople).toHaveBeenCalledTimes(1);
  });

  test("each key is a read for everybody of its own", async () => {
    const settings: Mock<ReadForPeople> = readForPeople();
    const emails: Mock<ReadForPeople> = readForPeople();

    await SharedReads.newPass({ people: ["a", "b"] }).run(
      async (): Promise<void> => {
        for (const person of ["a", "b"]) {
          await partOf(person, settings, readForOne("own"), "settings");
          await partOf(person, emails, readForOne("own"), "emails");
        }
      },
    );

    expect(settings).toHaveBeenCalledTimes(1);
    expect(emails).toHaveBeenCalledTimes(1);
  });

  test("a pass inside a pass that names its people is that pass: its reads are read for the same people", async () => {
    const forPeople: Mock<ReadForPeople> = readForPeople();

    await SharedReads.newPass({ people: ["a", "b"] }).run(
      async (): Promise<void> => {
        await SharedReads.share(async (): Promise<void> => {
          expect(await partOf("a", forPeople)).toBe("A's");
        });
        expect(await partOf("b", forPeople)).toBe("B's");
      },
    );

    expect(forPeople).toHaveBeenCalledTimes(1);
  });

  test("a pass that names people, entered inside one that does not, is the outer pass: everybody reads their own", async () => {
    const forPeople: Mock<ReadForPeople> = readForPeople();
    const forOne: Mock<ReadFunction> = readForOne("their own");
    const read: Mock<ReadFunction> = counter();

    await SharedReads.share(async (): Promise<void> => {
      await SharedReads.once("key", read);

      await SharedReads.newPass({ people: ["a"] }).run(
        async (): Promise<void> => {
          expect(await partOf("a", forPeople, forOne)).toBe("their own");
          // The outer pass's reads, still shared.
          await SharedReads.once("key", read);
        },
      );
    });

    expect(forPeople).not.toHaveBeenCalled();
    expect(forOne).toHaveBeenCalledTimes(1);
    expect(read).toHaveBeenCalledTimes(1);
  });

  /*
   * A notification seeds a person's setting as it tells them: written after
   * the pass read everybody's, it is theirs to read (#12603).
   */
  test("a person whose rows the pass wrote reads their own from then on, and the others are still handed their part", async () => {
    const forPeople: Mock<ReadForPeople> = readForPeople();
    const forOne: Mock<ReadFunction> = readForOne("their own, as written");

    await SharedReads.newPass({ people: ["a", "b", "c"] }).run(
      async (): Promise<void> => {
        expect(await partOf("a", forPeople, forOne)).toBe("A's");

        SharedReads.forgetPerson({ key: "key", userId: "B" });

        expect(await partOf("b", forPeople, forOne)).toBe(
          "their own, as written",
        );
        expect(await partOf("b", forPeople, forOne)).toBe(
          "their own, as written",
        );
        expect(await partOf("c", forPeople, forOne)).toBe("C's");
      },
    );

    expect(forPeople).toHaveBeenCalledTimes(1);
    expect(forOne).toHaveBeenCalledTimes(2);
  });

  test("forgotten before anybody read, by an id in any case: they read their own, and the read for everybody is made for the rest", async () => {
    const forPeople: Mock<ReadForPeople> = readForPeople();
    const forOne: Mock<ReadFunction> = readForOne("their own");
    const id: ObjectID = new ObjectID("B0000000-0000-4000-8000-00000000000B");

    await SharedReads.newPass({ people: ["a", id] }).run(
      async (): Promise<void> => {
        SharedReads.forgetPerson({ key: "key", userId: id });

        expect(
          await partOf(id.toString().toLowerCase(), forPeople, forOne),
        ).toBe("their own");
        expect(await partOf("a", forPeople, forOne)).toBe("A's");
      },
    );

    expect(forOne).toHaveBeenCalledTimes(1);
    expect(forPeople).toHaveBeenCalledTimes(1);
  });

  test("what is forgotten is forgotten for its key alone, and in its pass alone", async () => {
    const settings: Mock<ReadForPeople> = readForPeople();
    const emails: Mock<ReadForPeople> = readForPeople();
    const forOne: Mock<ReadFunction> = readForOne("own");

    await SharedReads.newPass({ people: ["a", "b"] }).run(
      async (): Promise<void> => {
        SharedReads.forgetPerson({ key: "settings", userId: "a" });

        expect(await partOf("a", settings, forOne, "settings")).toBe("own");
        expect(await partOf("a", emails, forOne, "emails")).toBe("A's");
      },
    );

    // The next pass reads everybody's again, a's too.
    await SharedReads.newPass({ people: ["a", "b"] }).run(
      async (): Promise<void> => {
        expect(await partOf("a", settings, forOne, "settings")).toBe("A's");
      },
    );

    expect(forOne).toHaveBeenCalledTimes(1);
    expect(settings).toHaveBeenCalledTimes(1);
  });

  test("outside a pass there is nothing to forget, and nothing is kept for one to come", async () => {
    const forPeople: Mock<ReadForPeople> = readForPeople();
    const forOne: Mock<ReadFunction> = readForOne("their own");

    SharedReads.forgetPerson({ key: "key", userId: "a" });

    await SharedReads.newPass({ people: ["a"] }).run(
      async (): Promise<void> => {
        expect(await partOf("a", forPeople, forOne)).toBe("A's");
      },
    );

    expect(forOne).not.toHaveBeenCalled();
  });

  test("the pass's answer and failure are its caller's", async () => {
    const pass: SharedReadsPass = SharedReads.newPass({ people: ["a"] });

    expect(
      await pass.run(async (): Promise<number> => {
        return 42;
      }),
    ).toBe(42);
    await expect(
      pass.run(async (): Promise<void> => {
        throw new Error("could not tell the owner");
      }),
    ).rejects.toThrow("could not tell the owner");

    expect(SharedReads.isSharing()).toBe(false);
  });
});

describe("SharedReads.byPerson", () => {
  interface Row {
    userId: unknown;
    value: string;
  }

  test("each person's rows, in the order read, by lower-cased id", () => {
    const id: ObjectID = new ObjectID("A0000000-0000-4000-8000-00000000000A");
    const rows: Array<Row> = [
      { userId: id, value: "first of a" },
      { userId: "B", value: "first of b" },
      { userId: id.toString().toLowerCase(), value: "second of a" },
      { userId: "b", value: "second of b" },
    ];

    const rowsOfPeople: Map<string, Array<Row>> = SharedReads.byPerson(
      rows,
      (row: Row): unknown => {
        return row.userId;
      },
    );

    expect(Array.from(rowsOfPeople.keys())).toEqual([
      "a0000000-0000-4000-8000-00000000000a",
      "b",
    ]);
    expect(
      rowsOfPeople
        .get("a0000000-0000-4000-8000-00000000000a")!
        .map((row: Row): string => {
          return row.value;
        }),
    ).toEqual(["first of a", "second of a"]);
    expect(
      rowsOfPeople.get("b")!.map((row: Row): string => {
        return row.value;
      }),
    ).toEqual(["first of b", "second of b"]);

    // The rows as read, not copies.
    expect(rowsOfPeople.get("b")![0]).toBe(rows[1]);
  });

  test("a row naming nobody is nobody's, and no rows are nobody's rows", () => {
    expect(
      SharedReads.byPerson(
        [
          { userId: undefined, value: "unnamed" },
          { userId: null, value: "null" },
          { userId: "", value: "empty" },
        ] as Array<Row>,
        (row: Row): unknown => {
          return row.userId;
        },
      ).size,
    ).toBe(0);

    expect(
      SharedReads.byPerson([], (row: Row): unknown => {
        return row.userId;
      }).size,
    ).toBe(0);
  });
});
