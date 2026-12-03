import PipelineCache, {
  FAILED_READ_LOG_INTERVAL_MS,
  FAILED_READ_RETRY_MS,
} from "../../FeatureSet/Telemetry/Utils/PipelineCache";
import logger from "Common/Server/Utils/Logger";

interface Deferred<T> {
  promise: Promise<T>;
  resolve: (value: T) => void;
  reject: (error: Error) => void;
}

function deferred<T>(): Deferred<T> {
  let resolve!: (value: T) => void;
  let reject!: (error: Error) => void;
  const promise: Promise<T> = new Promise<T>(
    (res: (value: T) => void, rej: (error: Error) => void) => {
      resolve = res;
      reject = rej;
    },
  );
  return { promise, resolve, reject };
}

// A microtask turn lets the registered loader run without real timers or I/O.
async function startLoads(): Promise<void> {
  await Promise.resolve();
}

describe("pipeline cache shared loads", () => {
  beforeEach(() => {
    jest.spyOn(Date, "now").mockReturnValue(0);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("shares one load and one result across 10,000 simultaneous callers", async () => {
    const cache: PipelineCache<Array<string>> = new PipelineCache(10, 100);
    const source: Deferred<Array<string>> = deferred();
    const load: jest.Mock = jest.fn(() => {
      return source.promise;
    });
    const calls: Array<Promise<Array<string>>> = Array.from(
      { length: 10_000 },
      () => {
        return cache.getOrLoad("project", load);
      },
    );
    await startLoads();
    expect(load).toHaveBeenCalledTimes(1);
    const value: Array<string> = ["pipeline"];
    source.resolve(value);
    for (const result of await Promise.all(calls)) {
      expect(result).toBe(value);
    }
    expect(await cache.getOrLoad("project", load)).toBe(value);
    expect(load).toHaveBeenCalledTimes(1);
  });

  test.each([[], false, 0, "", null])(
    "caches a valid empty result: %p",
    async (value: unknown) => {
      const cache: PipelineCache<unknown> = new PipelineCache(10, 100);
      const load: jest.Mock = jest.fn().mockResolvedValue(value);
      expect(await cache.getOrLoad("project", load)).toBe(value);
      expect(await cache.getOrLoad("project", load)).toBe(value);
      expect(load).toHaveBeenCalledTimes(1);
    },
  );

  test("loads different projects independently while a project is stalled", async () => {
    const cache: PipelineCache<string> = new PipelineCache(10, 100);
    const stalled: Deferred<string> = deferred();
    const first: Promise<string> = cache.getOrLoad("one", () => {
      return stalled.promise;
    });
    expect(
      await cache.getOrLoad("two", async () => {
        return "second";
      }),
    ).toBe("second");
    stalled.resolve("first");
    expect(await first).toBe("first");
  });

  test("all waiters observe failure and the next call can retry", async () => {
    const cache: PipelineCache<string> = new PipelineCache(10, 100);
    const source: Deferred<string> = deferred();
    const load: jest.Mock = jest.fn(() => {
      return source.promise;
    });
    const calls: Array<Promise<string>> = Array.from({ length: 1_000 }, () => {
      return cache.getOrLoad("project", load);
    });
    const settled: Promise<Array<PromiseSettledResult<string>>> =
      Promise.allSettled(calls);
    const error: Error = new Error("database unavailable");
    source.reject(error);
    for (const result of await settled) {
      expect(result).toEqual({ status: "rejected", reason: error });
    }
    expect(load).toHaveBeenCalledTimes(1);
    expect(
      await cache.getOrLoad("project", async () => {
        return "recovered";
      }),
    ).toBe("recovered");
  });

  test("synchronous loader failures are shared and do not poison retries", async () => {
    const cache: PipelineCache<string> = new PipelineCache(10, 100);
    const error: Error = new Error("constructor failure");
    const load: jest.Mock = jest.fn(() => {
      throw error;
    });
    const results: Array<PromiseSettledResult<string>> =
      await Promise.allSettled([
        cache.getOrLoad("project", load),
        cache.getOrLoad("project", load),
      ]);
    expect(load).toHaveBeenCalledTimes(1);
    expect(results).toEqual([
      { status: "rejected", reason: error },
      { status: "rejected", reason: error },
    ]);
    await expect(cache.getOrLoad("project", load)).rejects.toBe(error);
    expect(load).toHaveBeenCalledTimes(2);
  });

  test("TTL begins on completion and expired callers share one refresh", async () => {
    const now: jest.SpyInstance = jest.spyOn(Date, "now").mockReturnValue(0);
    const cache: PipelineCache<string> = new PipelineCache(10, 100);
    const source: Deferred<string> = deferred();
    const load: jest.Mock = jest.fn(() => {
      return source.promise;
    });
    const first: Promise<string> = cache.getOrLoad("project", load);
    now.mockReturnValue(500);
    source.resolve("old");
    await first;
    now.mockReturnValue(600);
    expect(await cache.getOrLoad("project", load)).toBe("old");
    expect(load).toHaveBeenCalledTimes(1);
    now.mockReturnValue(601);
    const refresh: jest.Mock = jest.fn().mockResolvedValue("new");
    expect(
      await Promise.all(
        Array.from({ length: 1_000 }, () => {
          return cache.getOrLoad("project", refresh);
        }),
      ),
    ).toEqual(Array(1_000).fill("new"));
    expect(refresh).toHaveBeenCalledTimes(1);
  });

  test("a failed refresh answers the value read last, and is tried again a few seconds later (#12532)", async () => {
    const now: jest.SpyInstance = jest.spyOn(Date, "now").mockReturnValue(0);
    jest.spyOn(logger, "warn").mockImplementation(() => {});
    const cache: PipelineCache<string> = new PipelineCache(10, 100);
    await cache.getOrLoad("project", async () => {
      return "old";
    });
    now.mockReturnValue(101);
    // It used to reject: the batch went without its configuration.
    expect(
      await cache.getOrLoad("project", async () => {
        throw new Error("refresh failed");
      }),
    ).toBe("old");
    now.mockReturnValue(102 + FAILED_READ_RETRY_MS);
    expect(
      await cache.getOrLoad("project", async () => {
        return "new";
      }),
    ).toBe("new");
  });

  test("a stalled load stops attracting callers after the sharing TTL", async () => {
    const now: jest.SpyInstance = jest.spyOn(Date, "now").mockReturnValue(0);
    const cache: PipelineCache<string> = new PipelineCache(1, 100);
    const old: Deferred<string> = deferred();
    const first: Promise<string> = cache.getOrLoad("project", () => {
      return old.promise;
    });
    now.mockReturnValue(101);
    const refresh: jest.Mock = jest.fn().mockResolvedValue("new");
    expect(await cache.getOrLoad("project", refresh)).toBe("new");
    old.resolve("old");
    expect(await first).toBe("old");
    // Late completion delivers to the old caller but cannot roll back the cache.
    expect(await cache.getOrLoad("project", refresh)).toBe("new");
    expect(refresh).toHaveBeenCalledTimes(1);
  });

  test.each(["resolve", "reject"])(
    "superseded load %s does not remove a pending replacement",
    async (outcome: string) => {
      const now: jest.SpyInstance = jest.spyOn(Date, "now").mockReturnValue(0);
      const cache: PipelineCache<string> = new PipelineCache(1, 100);
      const old: Deferred<string> = deferred();
      const next: Deferred<string> = deferred();
      const first: Promise<string> = cache.getOrLoad("project", () => {
        return old.promise;
      });
      const firstResult: Promise<Array<PromiseSettledResult<string>>> =
        Promise.allSettled([first]);
      now.mockReturnValue(101);
      const refresh: jest.Mock = jest.fn(() => {
        return next.promise;
      });
      const replacement: Promise<string> = cache.getOrLoad("project", refresh);
      if (outcome === "resolve") {
        old.resolve("old");
      } else {
        old.reject(new Error("old failed"));
      }
      await firstResult;
      const latest: Promise<string> = cache.getOrLoad("project", refresh);
      next.resolve("new");
      expect(await Promise.all([replacement, latest])).toEqual(["new", "new"]);
      expect(refresh).toHaveBeenCalledTimes(1);
    },
  );

  test("a backward clock jump cannot extend sharing of stalled work", async () => {
    const now: jest.SpyInstance = jest.spyOn(Date, "now").mockReturnValue(100);
    const cache: PipelineCache<string> = new PipelineCache(1, 100);
    const source: Deferred<string> = deferred();
    const old: Promise<string> = cache.getOrLoad("project", () => {
      return source.promise;
    });
    now.mockReturnValue(50);
    expect(
      await cache.getOrLoad("project", async () => {
        return "new";
      }),
    ).toBe("new");
    source.resolve("old");
    expect(await old).toBe("old");
  });

  test("evicts completed entries at capacity", async () => {
    const cache: PipelineCache<string> = new PipelineCache(2, 100);
    const load: jest.Mock = jest.fn().mockResolvedValue("value");
    await cache.getOrLoad("one", load);
    await cache.getOrLoad("two", load);
    await cache.getOrLoad("three", load);
    expect(load).toHaveBeenCalledTimes(3);
    await cache.getOrLoad("two", load);
    await cache.getOrLoad("three", load);
    expect(load).toHaveBeenCalledTimes(3);
    await cache.getOrLoad("one", load);
    expect(load).toHaveBeenCalledTimes(4);
  });

  test("bounds pending entries, allows overflow, and recovers slots after rejection", async () => {
    const cache: PipelineCache<string> = new PipelineCache(1, 100);
    const source: Deferred<string> = deferred();
    const held: Promise<string> = cache.getOrLoad("held", () => {
      return source.promise;
    });
    const rejected: Promise<Array<PromiseSettledResult<string>>> =
      Promise.allSettled([held]);
    const overflow: jest.Mock = jest.fn().mockResolvedValue("overflow");
    expect(
      await Promise.all([
        cache.getOrLoad("overflow", overflow),
        cache.getOrLoad("overflow", overflow),
      ]),
    ).toEqual(["overflow", "overflow"]);
    expect(overflow).toHaveBeenCalledTimes(2);
    // Overflow loads have no ownership slot, so they do not populate the cache.
    await cache.getOrLoad("overflow", overflow);
    expect(overflow).toHaveBeenCalledTimes(3);
    source.reject(new Error("failed"));
    await rejected;
    const next: jest.Mock = jest.fn().mockResolvedValue("next");
    await Promise.all([
      cache.getOrLoad("next", next),
      cache.getOrLoad("next", next),
    ]);
    expect(next).toHaveBeenCalledTimes(1);
  });

  test("an old overflow load cannot overwrite a later tracked result", async () => {
    const cache: PipelineCache<string> = new PipelineCache(1, 100);
    const held: Deferred<string> = deferred();
    const old: Deferred<string> = deferred();
    const heldCall: Promise<string> = cache.getOrLoad("held", () => {
      return held.promise;
    });
    const overflow: Promise<string> = cache.getOrLoad("project", () => {
      return old.promise;
    });
    held.resolve("held");
    await heldCall;
    const refresh: jest.Mock = jest.fn().mockResolvedValue("new");
    expect(await cache.getOrLoad("project", refresh)).toBe("new");
    old.resolve("old");
    expect(await overflow).toBe("old");
    expect(await cache.getOrLoad("project", refresh)).toBe("new");
    expect(refresh).toHaveBeenCalledTimes(1);
  });

  test.each([101, -1])(
    "an abandoned project releases ownership capacity when the clock reaches %i",
    async (time: number) => {
      const now: jest.SpyInstance = jest.spyOn(Date, "now").mockReturnValue(0);
      const cache: PipelineCache<string> = new PipelineCache(1, 100);
      const abandoned: Deferred<string> = deferred();
      const old: Promise<string> = cache.getOrLoad("abandoned", () => {
        return abandoned.promise;
      });
      now.mockReturnValue(time);
      const load: jest.Mock = jest.fn().mockResolvedValue("active");
      expect(
        await Promise.all([
          cache.getOrLoad("active", load),
          cache.getOrLoad("active", load),
        ]),
      ).toEqual(["active", "active"]);
      expect(await cache.getOrLoad("active", load)).toBe("active");
      expect(load).toHaveBeenCalledTimes(1);
      abandoned.resolve("old");
      expect(await old).toBe("old");
      expect(await cache.getOrLoad("active", load)).toBe("active");
      expect(load).toHaveBeenCalledTimes(1);
    },
  );

  test("completion releases pending slots across repeated unique project bursts", async () => {
    const cache: PipelineCache<number> = new PipelineCache(2, 100);
    const load: jest.Mock = jest.fn().mockResolvedValue(1);
    for (let round: number = 0; round < 100; round++) {
      await Promise.all(
        Array.from({ length: 20 }, () => {
          return cache.getOrLoad(`project-${round}`, load);
        }),
      );
    }
    expect(load).toHaveBeenCalledTimes(100);
  });

  test("instances keep signal-specific results isolated even for identical project IDs", async () => {
    const logs: PipelineCache<string> = new PipelineCache(10, 100);
    const traces: PipelineCache<string> = new PipelineCache(10, 100);
    const result: Array<string> = await Promise.all([
      logs.getOrLoad("project", async () => {
        return "logs";
      }),
      traces.getOrLoad("project", async () => {
        return "traces";
      }),
    ]);
    expect(result).toEqual(["logs", "traces"]);
  });
});

/*
 * A READ AGAIN THAT FAILS ANSWERS WHAT WAS READ LAST (#12532).
 *
 * A Postgres timeout, a pool used up, a failover: the batches of a project
 * whose configuration was read before keep it - its scrub rules still hide
 * its secrets, its drop filters still drop - instead of going without it.
 */
describe("a read again that fails keeps what was read last", () => {
  const DOWN: string = "Connection terminated due to connection timeout";

  let now: jest.SpyInstance;
  let warnings: Array<string>;

  const failing: () => Promise<never> = (): Promise<never> => {
    return Promise.reject(new Error(DOWN));
  };

  beforeEach(() => {
    now = jest.spyOn(Date, "now").mockReturnValue(0);
    warnings = [];
    jest.spyOn(logger, "warn").mockImplementation(((message: unknown): void => {
      warnings.push(
        message instanceof Error ? message.message : String(message),
      );
    }) as never);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("every caller of the read that failed gets what was read last, from one read", async () => {
    const cache: PipelineCache<Array<string>> = new PipelineCache(10, 100);
    const rules: Array<string> = ["hide emails"];
    await cache.getOrLoad("project", async () => {
      return rules;
    });
    now.mockReturnValue(101);
    const source: Deferred<Array<string>> = deferred();
    const load: jest.Mock = jest.fn(() => {
      return source.promise;
    });
    const calls: Array<Promise<Array<string>>> = Array.from(
      { length: 1_000 },
      () => {
        return cache.getOrLoad("project", load);
      },
    );
    await startLoads();
    source.reject(new Error(DOWN));
    for (const result of await Promise.all(calls)) {
      expect(result).toBe(rules);
    }
    expect(load).toHaveBeenCalledTimes(1);
  });

  test("it is read again FAILED_READ_RETRY_MS later, not by every call, and a read that succeeds is used at once, for a full TTL", async () => {
    const cache: PipelineCache<string> = new PipelineCache(10, 100);
    await cache.getOrLoad("project", async () => {
      return "old";
    });
    now.mockReturnValue(101);
    const load: jest.Mock = jest.fn(failing);
    expect(await cache.getOrLoad("project", load)).toBe("old");
    now.mockReturnValue(101 + FAILED_READ_RETRY_MS);
    expect(await cache.getOrLoad("project", load)).toBe("old");
    expect(load).toHaveBeenCalledTimes(1);
    now.mockReturnValue(102 + FAILED_READ_RETRY_MS);
    expect(await cache.getOrLoad("project", load)).toBe("old");
    expect(load).toHaveBeenCalledTimes(2);
    const refreshedAt: number = 103 + 2 * FAILED_READ_RETRY_MS;
    now.mockReturnValue(refreshedAt);
    const refresh: jest.Mock = jest.fn().mockResolvedValue("new");
    expect(await cache.getOrLoad("project", refresh)).toBe("new");
    now.mockReturnValue(refreshedAt + 100);
    expect(await cache.getOrLoad("project", refresh)).toBe("new");
    expect(refresh).toHaveBeenCalledTimes(1);
  });

  test.each([[[]], [""], [0], [false], [null]])(
    "an empty value read last is what a failed read answers: the project had none (%p)",
    async (value: unknown) => {
      const cache: PipelineCache<unknown> = new PipelineCache(10, 100);
      await cache.getOrLoad("project", async () => {
        return value;
      });
      now.mockReturnValue(101);
      expect(await cache.getOrLoad("project", failing)).toBe(value);
    },
  );

  test("a project never read here: a read that fails rejects, as before, and the next call reads again", async () => {
    const cache: PipelineCache<string> = new PipelineCache(10, 100);
    const load: jest.Mock = jest.fn(failing);
    await expect(cache.getOrLoad("project", load)).rejects.toThrow(DOWN);
    await expect(cache.getOrLoad("project", load)).rejects.toThrow(DOWN);
    expect(load).toHaveBeenCalledTimes(2);
    // Nothing logged here: its caller logs it, or fails closed.
    expect(warnings).toEqual([]);
  });

  test("forget() lets a project's read go: a read that fails after it rejects, and a load in flight keeps nothing", async () => {
    const cache: PipelineCache<string> = new PipelineCache(10, 100);
    await cache.getOrLoad("project", async () => {
      return "old";
    });
    cache.forget("project");
    await expect(cache.getOrLoad("project", failing)).rejects.toThrow(DOWN);

    const source: Deferred<string> = deferred();
    const inFlight: Promise<string> = cache.getOrLoad("project", () => {
      return source.promise;
    });
    await startLoads();
    cache.forget("project");
    source.resolve("read as it was forgotten");
    expect(await inFlight).toBe("read as it was forgotten");
    await expect(cache.getOrLoad("project", failing)).rejects.toThrow(DOWN);
  });

  test("forget() lets only that project's read go", async () => {
    const cache: PipelineCache<string> = new PipelineCache(10, 100);
    await cache.getOrLoad("one", async () => {
      return "one";
    });
    await cache.getOrLoad("two", async () => {
      return "two";
    });
    cache.forget("one");
    now.mockReturnValue(101);
    await expect(cache.getOrLoad("one", failing)).rejects.toThrow(DOWN);
    expect(await cache.getOrLoad("two", failing)).toBe("two");
  });

  test("clear() and PipelineCache.clearAll() let every project's read go", async () => {
    const first: PipelineCache<string> = new PipelineCache(10, 100);
    const second: PipelineCache<string> = new PipelineCache(10, 100);
    await first.getOrLoad("project", async () => {
      return "first";
    });
    await second.getOrLoad("project", async () => {
      return "second";
    });
    first.clear();
    await expect(first.getOrLoad("project", failing)).rejects.toThrow(DOWN);
    PipelineCache.clearAll();
    await expect(second.getOrLoad("project", failing)).rejects.toThrow(DOWN);
  });

  test("a superseded read that fails answers its callers the newer read, and leaves the newer read's TTL as it is", async () => {
    const cache: PipelineCache<string> = new PipelineCache(10, 100);
    await cache.getOrLoad("project", async () => {
      return "first";
    });
    now.mockReturnValue(101);
    const stalled: Deferred<string> = deferred();
    const old: Promise<string> = cache.getOrLoad("project", () => {
      return stalled.promise;
    });
    await startLoads();
    // Stalled past the sharing TTL: the next call reads again, and has it.
    now.mockReturnValue(202);
    expect(
      await cache.getOrLoad("project", async () => {
        return "second";
      }),
    ).toBe("second");
    stalled.reject(new Error(DOWN));
    expect(await old).toBe("second");
    // "second" expires a TTL after its read, not FAILED_READ_RETRY_MS after the failure.
    const load: jest.Mock = jest.fn().mockResolvedValue("third");
    now.mockReturnValue(302);
    expect(await cache.getOrLoad("project", load)).toBe("second");
    now.mockReturnValue(303);
    expect(await cache.getOrLoad("project", load)).toBe("third");
    expect(load).toHaveBeenCalledTimes(1);
  });

  test("at most maxEntries projects' reads are kept, the one read longest ago let go first", async () => {
    const cache: PipelineCache<string> = new PipelineCache(2, 100);
    await cache.getOrLoad("one", async () => {
      return "one";
    });
    await cache.getOrLoad("two", async () => {
      return "two";
    });
    now.mockReturnValue(101);
    // "one" read again is now the newest read; "three" makes room by "two".
    await cache.getOrLoad("one", async () => {
      return "one again";
    });
    await cache.getOrLoad("three", async () => {
      return "three";
    });
    now.mockReturnValue(202);
    expect(await cache.getOrLoad("one", failing)).toBe("one again");
    expect(await cache.getOrLoad("three", failing)).toBe("three");
    await expect(cache.getOrLoad("two", failing)).rejects.toThrow(DOWN);
  });

  test("logged once a FAILED_READ_LOG_INTERVAL_MS for each kind: the project, how old what is used is, and how many failed since", async () => {
    const scrubRules: PipelineCache<string> = new PipelineCache(
      10,
      100,
      "log scrub rules",
    );
    const dropFilters: PipelineCache<string> = new PipelineCache(
      10,
      100,
      "log drop filters",
    );

    for (const project of ["p1", "p2"]) {
      await scrubRules.getOrLoad(project, async () => {
        return "rules";
      });
    }
    await dropFilters.getOrLoad("p1", async () => {
      return "filters";
    });

    now.mockReturnValue(5_000);
    expect(await scrubRules.getOrLoad("p1", failing)).toBe("rules");
    expect(await scrubRules.getOrLoad("p2", failing)).toBe("rules");
    expect(await dropFilters.getOrLoad("p1", failing)).toBe("filters");

    expect(warnings).toEqual([
      `Telemetry ingest: could not read the log scrub rules of project p1; the log scrub rules it read 5 s ago are used until they can be read, tried again every ${FAILED_READ_RETRY_MS / 1000} s`,
      DOWN,
      `Telemetry ingest: could not read the log drop filters of project p1; the log drop filters it read 5 s ago are used until they can be read, tried again every ${FAILED_READ_RETRY_MS / 1000} s`,
      DOWN,
    ]);

    // p1 again past its retry interval: counted, not logged.
    now.mockReturnValue(5_001 + FAILED_READ_RETRY_MS);
    expect(await scrubRules.getOrLoad("p1", failing)).toBe("rules");
    expect(warnings).toHaveLength(4);

    // A minute after the last report: logged, with the two not logged since.
    now.mockReturnValue(5_000 + FAILED_READ_LOG_INTERVAL_MS);
    expect(await scrubRules.getOrLoad("p2", failing)).toBe("rules");
    expect(warnings).toHaveLength(6);
    expect(warnings[4]).toBe(
      `Telemetry ingest: could not read the log scrub rules of project p2; the log scrub rules it read ${Math.round((5_000 + FAILED_READ_LOG_INTERVAL_MS) / 1000)} s ago are used until they can be read, tried again every ${FAILED_READ_RETRY_MS / 1000} s (2 more failed since the last report)`,
    );
  });

  test("a clock moved back logs at once rather than waiting for it to catch up", async () => {
    const cache: PipelineCache<string> = new PipelineCache(10, 100);
    await cache.getOrLoad("one", async () => {
      return "one";
    });
    now.mockReturnValue(10_000);
    expect(await cache.getOrLoad("one", failing)).toBe("one");
    now.mockReturnValue(5_000);
    await cache.getOrLoad("two", async () => {
      return "two";
    });
    now.mockReturnValue(5_101);
    expect(await cache.getOrLoad("two", failing)).toBe("two");
    expect(
      warnings.filter((message: string): boolean => {
        return message.startsWith("Telemetry ingest:");
      }),
    ).toHaveLength(2);
  });

  test("a log that throws does not fail the read: it still answers what was read last", async () => {
    (logger.warn as unknown as jest.Mock).mockImplementation(() => {
      throw new Error("log sink down");
    });
    const cache: PipelineCache<string> = new PipelineCache(10, 100);
    await cache.getOrLoad("project", async () => {
      return "old";
    });
    now.mockReturnValue(101);
    expect(await cache.getOrLoad("project", failing)).toBe("old");
  });
});
