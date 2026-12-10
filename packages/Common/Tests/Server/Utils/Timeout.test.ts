import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { Mock } from "jest-mock";
import {
  OperationTimeoutError,
  withTimeout,
} from "../../../Server/Utils/Timeout";

const settleMicrotasks: () => Promise<void> = async (): Promise<void> => {
  for (let round: number = 0; round < 10; round++) {
    await Promise.resolve();
  }
};

afterEach(() => {
  jest.useRealTimers();
  jest.restoreAllMocks();
});

describe("OperationTimeoutError", () => {
  test("carries what, timeoutInMs, Error inheritance, and the standard message", () => {
    const err: OperationTimeoutError = new OperationTimeoutError("Valkey", 250);

    expect(err).toBeInstanceOf(Error);
    expect(err).toBeInstanceOf(OperationTimeoutError);
    expect(err.name).toBe("OperationTimeoutError");
    expect(err.what).toBe("Valkey");
    expect(err.timeoutInMs).toBe(250);
    expect(err.message).toBe("Valkey did not answer within 250\u00A0ms.");
  });

  test("accepts an explicit message override while keeping what and timeoutInMs", () => {
    const err: OperationTimeoutError = new OperationTimeoutError(
      "Expo",
      30_000,
      "Expo did not answer the push within 30 seconds.",
    );

    expect(err).toBeInstanceOf(OperationTimeoutError);
    expect(err.what).toBe("Expo");
    expect(err.timeoutInMs).toBe(30_000);
    expect(err.message).toBe("Expo did not answer the push within 30 seconds.");
  });
});

describe("withTimeout", () => {
  test("resolves with the operation's answer in time, clears its timer, and does not abort its signal", async () => {
    jest.useFakeTimers();

    const seen: { signal?: AbortSignal } = {};
    let resolveWork!: (value: string) => void;

    const pending: Promise<string> = withTimeout<string>({
      what: "Valkey",
      timeoutInMs: 500,
      run: (signal: AbortSignal): Promise<string> => {
        seen.signal = signal;
        return new Promise<string>((resolve: (value: string) => void) => {
          resolveWork = resolve;
        });
      },
    });

    expect(jest.getTimerCount()).toBe(1);
    expect(seen.signal?.aborted).toBe(false);

    jest.advanceTimersByTime(499);
    resolveWork("pong");

    await expect(pending).resolves.toBe("pong");
    expect(seen.signal?.aborted).toBe(false);
    expect(jest.getTimerCount()).toBe(0);
  });

  test("rejects with OperationTimeoutError when time expires, clears its timer, and aborts the signal with that error", async () => {
    jest.useFakeTimers();

    const seen: { signal?: AbortSignal; caught?: unknown } = {};

    const pending: Promise<void> = withTimeout<string>({
      what: "ClickHouse",
      timeoutInMs: 250,
      run: (signal: AbortSignal): Promise<string> => {
        seen.signal = signal;
        return new Promise<string>(() => {
          // Never settles.
        });
      },
    }).then(
      () => {
        // Unreachable.
      },
      (err: unknown) => {
        seen.caught = err;
      },
    );

    expect(jest.getTimerCount()).toBe(1);

    jest.advanceTimersByTime(249);
    await settleMicrotasks();
    expect(seen.caught).toBeUndefined();
    expect(seen.signal?.aborted).toBe(false);

    jest.advanceTimersByTime(1);
    await pending;

    expect(seen.caught).toBeInstanceOf(OperationTimeoutError);
    expect((seen.caught as OperationTimeoutError).what).toBe("ClickHouse");
    expect((seen.caught as OperationTimeoutError).timeoutInMs).toBe(250);
    expect((seen.caught as OperationTimeoutError).message).toBe(
      "ClickHouse did not answer within 250\u00A0ms.",
    );
    expect(seen.signal?.aborted).toBe(true);
    expect(seen.signal?.reason).toBe(seen.caught);
    expect(jest.getTimerCount()).toBe(0);
  });

  test("propagates an async rejection in time, clears its timer, and does not abort its signal", async () => {
    jest.useFakeTimers();

    const seen: { signal?: AbortSignal } = {};
    const boom: Error = new Error("ECONNREFUSED");

    await expect(
      withTimeout<string>({
        what: "PostgreSQL",
        timeoutInMs: 500,
        run: async (signal: AbortSignal): Promise<string> => {
          seen.signal = signal;
          throw boom;
        },
      }),
    ).rejects.toBe(boom);

    expect(seen.signal?.aborted).toBe(false);
    expect(jest.getTimerCount()).toBe(0);
  });

  test("catches a synchronous throw from run, clears its timer, and rejects with that error", async () => {
    jest.useFakeTimers();

    const syncBoom: Error = new Error("synchronous failure");

    await expect(
      withTimeout<string>({
        what: "Valkey",
        timeoutInMs: 500,
        run: (): Promise<string> => {
          throw syncBoom;
        },
      }),
    ).rejects.toBe(syncBoom);

    expect(jest.getTimerCount()).toBe(0);
  });

  test("calls unref() on its timer so a pending wait never keeps Node alive", async () => {
    const unrefSpy: Mock<() => void> = jest.fn();
    let capturedCallback: (() => void) | undefined = undefined;

    const fakeHandle: { unref: () => void } = {
      unref: unrefSpy,
    };

    jest.spyOn(global, "setTimeout").mockImplementation(((
      fn: () => void,
    ): unknown => {
      capturedCallback = fn;
      return fakeHandle;
    }) as unknown as typeof setTimeout);
    const clearTimeoutSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(global, "clearTimeout")
      .mockImplementation(((): void => {}) as unknown as typeof clearTimeout);

    const pending: Promise<string> = withTimeout<string>({
      what: "Valkey",
      timeoutInMs: 1_000,
      run: (): Promise<string> => {
        return new Promise<string>(() => {
          // Never settles.
        });
      },
    });

    expect(unrefSpy).toHaveBeenCalledTimes(1);
    expect(capturedCallback).toBeDefined();

    capturedCallback!();

    await expect(pending).rejects.toBeInstanceOf(OperationTimeoutError);
    expect(clearTimeoutSpy).toHaveBeenCalledWith(fakeHandle);
  });

  test("absorbs a late rejection after timeout without triggering unhandledRejection", async () => {
    const unhandled: Array<unknown> = [];
    const onUnhandled: (reason: unknown) => void = (reason: unknown): void => {
      unhandled.push(reason);
    };

    process.on("unhandledRejection", onUnhandled);

    try {
      let rejectWork!: (err: Error) => void;

      await expect(
        withTimeout<string>({
          what: "Valkey",
          timeoutInMs: 15,
          run: (): Promise<string> => {
            return new Promise<string>(
              (
                _resolve: (value: string) => void,
                reject: (err: Error) => void,
              ) => {
                rejectWork = reject;
              },
            );
          },
        }),
      ).rejects.toBeInstanceOf(OperationTimeoutError);

      // The abandoned operation rejects later, after the timeout already won.
      rejectWork(new Error("late socket hang up"));

      await new Promise<void>((resolve: () => void) => {
        setTimeout(resolve, 25);
      });

      expect(unhandled).toEqual([]);
    } finally {
      process.off("unhandledRejection", onUnhandled);
    }
  });

  test("rejects with OperationTimeoutError even when aborting immediately rejects run with a different error", async () => {
    jest.useFakeTimers();

    const pending: Promise<string> = withTimeout<string>({
      what: "ClickHouse",
      timeoutInMs: 100,
      run: (signal: AbortSignal): Promise<string> => {
        return new Promise<string>(
          (_resolve: (value: string) => void, reject: (err: Error) => void) => {
            signal.addEventListener("abort", () => {
              reject(new Error("different abort error"));
            });
          },
        );
      },
    });

    const outcome: Promise<unknown> = pending.catch((err: unknown) => {
      return err;
    });

    jest.advanceTimersByTime(100);

    const err: unknown = await outcome;

    expect(err).toBeInstanceOf(OperationTimeoutError);
    expect((err as OperationTimeoutError).message).toBe(
      "ClickHouse did not answer within 100\u00A0ms.",
    );
  });

  test("ignores a late resolution after timeout", async () => {
    jest.useFakeTimers();

    let resolveWork!: (value: string) => void;

    const pending: Promise<string> = withTimeout<string>({
      what: "Valkey",
      timeoutInMs: 100,
      run: (): Promise<string> => {
        return new Promise<string>((resolve: (value: string) => void) => {
          resolveWork = resolve;
        });
      },
    });

    const outcome: Promise<unknown> = pending.catch((err: unknown) => {
      return err;
    });

    jest.advanceTimersByTime(100);

    expect(await outcome).toBeInstanceOf(OperationTimeoutError);

    // Resolving after timeout must not throw or leave timers behind.
    resolveWork("late answer");
    await settleMicrotasks();
    expect(jest.getTimerCount()).toBe(0);
  });

  test.each([0, -1, -500, Number.NaN])(
    "rejects deterministically without arming a timer or calling run when timeoutInMs is %s",
    async (timeoutInMs: number) => {
      jest.useFakeTimers();

      const run: Mock<(signal: AbortSignal) => Promise<string>> = jest.fn(
        async (): Promise<string> => {
          return "should not run";
        },
      );

      await expect(
        withTimeout<string>({
          what: "Valkey",
          timeoutInMs,
          run,
        }),
      ).rejects.toBeInstanceOf(OperationTimeoutError);

      expect(run).not.toHaveBeenCalled();
      expect(jest.getTimerCount()).toBe(0);
    },
  );

  test("does not arm a timer when timeoutInMs is Infinity", async () => {
    jest.useFakeTimers();

    let resolveWork!: (value: string) => void;

    const pending: Promise<string> = withTimeout<string>({
      what: "Valkey",
      timeoutInMs: Number.POSITIVE_INFINITY,
      run: (): Promise<string> => {
        return new Promise<string>((resolve: (value: string) => void) => {
          resolveWork = resolve;
        });
      },
    });

    expect(jest.getTimerCount()).toBe(0);

    resolveWork("done");
    await expect(pending).resolves.toBe("done");
  });

  test("rejects immediately without calling run when the outer signal is already aborted", async () => {
    jest.useFakeTimers();

    const outer: AbortController = new AbortController();
    const cancelReason: Error = new Error("caller gave up");
    outer.abort(cancelReason);

    const run: Mock<(signal: AbortSignal) => Promise<string>> = jest.fn(
      async (): Promise<string> => {
        return "should not run";
      },
    );

    await expect(
      withTimeout<string>({
        what: "ClickHouse",
        timeoutInMs: 1_000,
        signal: outer.signal,
        run,
      }),
    ).rejects.toBe(cancelReason);

    expect(run).not.toHaveBeenCalled();
    expect(jest.getTimerCount()).toBe(0);
  });

  test("aborts the inner signal, clears the timer, and rejects when the outer signal aborts in flight", async () => {
    jest.useFakeTimers();

    const outer: AbortController = new AbortController();
    const cancelReason: Error = new Error("request closed");
    const seen: { signal?: AbortSignal } = {};
    let rejectWork!: (err: Error) => void;

    const pending: Promise<string> = withTimeout<string>({
      what: "ClickHouse",
      timeoutInMs: 5_000,
      signal: outer.signal,
      run: (signal: AbortSignal): Promise<string> => {
        seen.signal = signal;
        return new Promise<string>(
          (_resolve: (value: string) => void, reject: (err: Error) => void) => {
            rejectWork = reject;
          },
        );
      },
    });

    const outcome: Promise<unknown> = pending.catch((err: unknown) => {
      return err;
    });

    expect(jest.getTimerCount()).toBe(1);
    expect(seen.signal?.aborted).toBe(false);

    outer.abort(cancelReason);

    expect(await outcome).toBe(cancelReason);
    expect(seen.signal?.aborted).toBe(true);
    expect(seen.signal?.reason).toBe(cancelReason);
    expect(jest.getTimerCount()).toBe(0);

    // Late rejection after outer abort is absorbed too.
    rejectWork(new Error("late failure after outer abort"));
    await settleMicrotasks();
  });

  test("removes the outer signal abort listener when work settles or times out", async () => {
    jest.useFakeTimers();

    const outer: AbortController = new AbortController();
    const removeSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
      outer.signal,
      "removeEventListener",
    );

    await withTimeout<string>({
      what: "Valkey",
      timeoutInMs: 1_000,
      signal: outer.signal,
      run: async (): Promise<string> => {
        return "ok";
      },
    });

    expect(removeSpy).toHaveBeenCalledWith("abort", expect.any(Function));

    removeSpy.mockClear();

    const timedOut: Promise<unknown> = withTimeout<string>({
      what: "Valkey",
      timeoutInMs: 100,
      signal: outer.signal,
      run: (): Promise<string> => {
        return new Promise<string>(() => {
          // Never settles.
        });
      },
    }).catch((err: unknown) => {
      return err;
    });

    jest.advanceTimersByTime(100);
    expect(await timedOut).toBeInstanceOf(OperationTimeoutError);
    expect(removeSpy).toHaveBeenCalledWith("abort", expect.any(Function));
  });

  test("supports an explicit message override and custom timeout error factory", async () => {
    jest.useFakeTimers();

    const withMessage: Promise<unknown> = withTimeout<string>({
      what: "Expo",
      timeoutInMs: 30_000,
      message: "Expo did not answer the push within 30 seconds.",
      run: (): Promise<string> => {
        return new Promise<string>(() => {});
      },
    }).catch((err: unknown) => {
      return err;
    });

    jest.advanceTimersByTime(30_000);

    const messageErr: unknown = await withMessage;

    expect(messageErr).toBeInstanceOf(OperationTimeoutError);
    expect((messageErr as OperationTimeoutError).what).toBe("Expo");
    expect((messageErr as OperationTimeoutError).timeoutInMs).toBe(30_000);
    expect((messageErr as OperationTimeoutError).message).toBe(
      "Expo did not answer the push within 30 seconds.",
    );

    class CustomDeadlineError extends OperationTimeoutError {
      public readonly seconds: number;

      public constructor(what: string, timeoutInMs: number) {
        const seconds: number = Math.round(timeoutInMs / 1000);
        super(what, timeoutInMs, `${what} timed out (${seconds}s).`);
        this.name = "CustomDeadlineError";
        this.seconds = seconds;
      }
    }

    const seen: { signal?: AbortSignal } = {};
    const withCustomError: Promise<unknown> = withTimeout<string>({
      what: "ClickHouse's disks",
      timeoutInMs: 6_000,
      createTimeoutError: (what: string, timeoutInMs: number): Error => {
        return new CustomDeadlineError(what, timeoutInMs);
      },
      run: (signal: AbortSignal): Promise<string> => {
        seen.signal = signal;
        return new Promise<string>(() => {});
      },
    }).catch((err: unknown) => {
      return err;
    });

    jest.advanceTimersByTime(6_000);

    const customErr: unknown = await withCustomError;

    expect(customErr).toBeInstanceOf(CustomDeadlineError);
    expect(customErr).toBeInstanceOf(OperationTimeoutError);
    expect((customErr as CustomDeadlineError).seconds).toBe(6);
    expect(seen.signal?.aborted).toBe(true);
    expect(seen.signal?.reason).toBe(customErr);
  });

  test("preserves an already-settled operation when fake timers advance before microtasks drain", async () => {
    jest.useFakeTimers();

    const resolved: Promise<string> = withTimeout<string>({
      what: "PostgreSQL",
      timeoutInMs: 100,
      run: async (): Promise<string> => {
        return "answered";
      },
    });
    const boom: Error = new Error("ECONNREFUSED");
    const rejected: Promise<string> = withTimeout<string>({
      what: "Valkey",
      timeoutInMs: 100,
      run: async (): Promise<string> => {
        throw boom;
      },
    });

    // Attach catch before advancing timers so rejection is never unhandled.
    const rejectedError: Promise<unknown> = rejected.catch((err: unknown) => {
      return err;
    });

    jest.advanceTimersByTime(100);

    await expect(resolved).resolves.toBe("answered");
    await expect(rejectedError).resolves.toBe(boom);
    expect(jest.getTimerCount()).toBe(0);
  });

  test("works end-to-end with real timers and leaves no open handles", async () => {
    const fast: string = await withTimeout<string>({
      what: "Valkey",
      timeoutInMs: 5_000,
      run: async (): Promise<string> => {
        return "fast";
      },
    });

    expect(fast).toBe("fast");

    let aborted: boolean = false;
    await expect(
      withTimeout<string>({
        what: "Valkey",
        timeoutInMs: 20,
        run: (signal: AbortSignal): Promise<string> => {
          signal.addEventListener("abort", () => {
            aborted = true;
          });
          return new Promise<string>(() => {
            // Never settles.
          });
        },
      }),
    ).rejects.toThrow("Valkey did not answer within 20\u00A0ms.");

    expect(aborted).toBe(true);
  });
});
