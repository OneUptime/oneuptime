import SharedReads from "../../../Server/Utils/SharedReads";
import { describe, expect, jest, test } from "@jest/globals";
import type { Mock } from "jest-mock";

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
