import PipelineCache, {
  FAILED_READ_LOG_INTERVAL_MS,
  FAILED_READ_RETRY_MS,
} from "../../FeatureSet/Telemetry/Utils/PipelineCache";
import logger from "Common/Server/Utils/Logger";
import TelemetryConfigVersions, {
  CONFIG_KEPT_WHILE_UNCHANGED_MS,
  TelemetryConfigKind,
  TelemetryConfigVersion,
} from "Common/Server/Utils/Telemetry/TelemetryConfigVersions";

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

/*
 * READ AGAIN WHEN IT CHANGED, NOT EVERY MINUTE (#12534).
 *
 * A cache of a kind keeps a project's configuration with where the kind and
 * the project stood when its read began (TelemetryConfigVersions, answered
 * by the test here): kept up to CONFIG_KEPT_WHILE_UNCHANGED_MS while nothing
 * of the kind changed; the project read again once its own version moved;
 * every project once the generation of every project moved; and, while
 * where the kind stands cannot be read, kept the TTL it was given, as
 * before. An entry is used while now <= when it runs out, as the cache's
 * TTL is: a millisecond more and it is read again.
 */
describe("a cache of a kind: read again when the configuration changed, not every minute (#12534)", () => {
  const MINUTE_MS: number = 60 * 1000;
  let now: number;
  let version: TelemetryConfigVersion | null;
  let projectVersions: Map<string, string | null>;
  let projectVersionReads: number;

  // Every step a load takes before it reads, without timers.
  async function untilSettled(): Promise<void> {
    for (let turn: number = 0; turn < 20; turn++) {
      await Promise.resolve();
    }
  }

  function cacheOf(
    readsOnlyItsKind?: (value: string) => boolean,
  ): PipelineCache<string> {
    return new PipelineCache<string>(
      10,
      MINUTE_MS,
      "log scrub rules",
      TelemetryConfigKind.LogScrubRules,
      readsOnlyItsKind,
    );
  }

  // A write of the kind, in `projectId` (null: one that does not say whose).
  function written(projectId: string | null): void {
    const moved: TelemetryConfigVersion = version || {
      kindGeneration: "k0",
      everyProjectGeneration: "e0",
    };

    if (projectId === null) {
      version = {
        ...moved,
        everyProjectGeneration: `${moved.everyProjectGeneration}+`,
      };
      return;
    }

    projectVersions.set(projectId, `${projectVersions.get(projectId) || "0"}+`);
    version = { ...moved, kindGeneration: `${moved.kindGeneration}+` };
  }

  beforeEach(() => {
    now = 1_000_000;
    version = { kindGeneration: "k1", everyProjectGeneration: "e1" };
    projectVersions = new Map<string, string | null>();
    projectVersionReads = 0;

    jest.spyOn(Date, "now").mockImplementation(() => {
      return now;
    });
    jest
      .spyOn(TelemetryConfigVersions, "getVersion")
      .mockImplementation(
        async (
          kind: TelemetryConfigKind,
        ): Promise<TelemetryConfigVersion | null> => {
          expect(kind).toBe(TelemetryConfigKind.LogScrubRules);
          return version ? { ...version } : null;
        },
      );
    jest
      .spyOn(TelemetryConfigVersions, "getProjectVersion")
      .mockImplementation(
        async (
          kind: TelemetryConfigKind,
          projectId: string,
        ): Promise<string | null> => {
          expect(kind).toBe(TelemetryConfigKind.LogScrubRules);
          projectVersionReads++;
          return projectVersions.has(projectId)
            ? (projectVersions.get(projectId) as string | null)
            : "0";
        },
      );
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("while nothing of the kind changed, a project is read once in CONFIG_KEPT_WHILE_UNCHANGED_MS, not every minute", async () => {
    expect(CONFIG_KEPT_WHILE_UNCHANGED_MS).toBe(10 * MINUTE_MS);

    const cache: PipelineCache<string> = cacheOf();
    const load: jest.Mock = jest.fn().mockResolvedValue("rules v1");

    expect(await cache.getOrLoad("p1", load)).toBe("rules v1");
    // Its version is read before it is.
    expect(projectVersionReads).toBe(1);

    for (let minute: number = 1; minute <= 10; minute++) {
      now += MINUTE_MS;
      expect(await cache.getOrLoad("p1", load)).toBe("rules v1");
    }

    // Ten minutes on: no query, and nothing asked of Valkey but where the kind stands.
    expect(load).toHaveBeenCalledTimes(1);
    expect(projectVersionReads).toBe(1);

    // Then read again all the same: a write from outside OneUptime is seen.
    now += 1;
    expect(await cache.getOrLoad("p1", load)).toBe("rules v1");
    expect(load).toHaveBeenCalledTimes(2);
  });

  test("a project's own change is read by its next batch, at once", async () => {
    const cache: PipelineCache<string> = cacheOf();
    const load: jest.Mock = jest
      .fn()
      .mockResolvedValueOnce("rules v1")
      .mockResolvedValueOnce("rules v2");

    expect(await cache.getOrLoad("p1", load)).toBe("rules v1");

    written("p1");
    now += 1000;

    expect(await cache.getOrLoad("p1", load)).toBe("rules v2");
    expect(load).toHaveBeenCalledTimes(2);

    // And kept again, under where things stand now.
    now += 5 * MINUTE_MS;
    expect(await cache.getOrLoad("p1", load)).toBe("rules v2");
    expect(load).toHaveBeenCalledTimes(2);
  });

  test("another project's change: this project's version is read once, and what was read is kept", async () => {
    const cache: PipelineCache<string> = cacheOf();
    const load: jest.Mock = jest.fn().mockResolvedValue("rules v1");

    await cache.getOrLoad("p1", load);
    written("p2");

    expect(await cache.getOrLoad("p1", load)).toBe("rules v1");
    expect(load).toHaveBeenCalledTimes(1);
    expect(projectVersionReads).toBe(2);

    // Found unchanged under where the kind stands now: not asked again.
    for (let batch: number = 0; batch < 20; batch++) {
      expect(await cache.getOrLoad("p1", load)).toBe("rules v1");
    }
    expect(projectVersionReads).toBe(2);
  });

  test("batches that ask together after a change share one read", async () => {
    const cache: PipelineCache<string> = cacheOf();
    const load: jest.Mock = jest
      .fn()
      .mockResolvedValueOnce("rules v1")
      .mockResolvedValueOnce("rules v2");

    await cache.getOrLoad("p1", load);
    written("p1");

    const answers: Array<string> = await Promise.all(
      Array.from({ length: 50 }, () => {
        return cache.getOrLoad("p1", load);
      }),
    );

    expect(new Set(answers)).toEqual(new Set(["rules v2"]));
    expect(load).toHaveBeenCalledTimes(2);
  });

  test("a write that does not say whose project: every project is read again", async () => {
    const cache: PipelineCache<string> = cacheOf();
    const load: jest.Mock = jest.fn().mockResolvedValue("rules");

    await cache.getOrLoad("p1", load);
    await cache.getOrLoad("p2", load);
    expect(load).toHaveBeenCalledTimes(2);

    written(null);

    await cache.getOrLoad("p1", load);
    await cache.getOrLoad("p2", load);
    expect(load).toHaveBeenCalledTimes(4);

    // Then kept again.
    now += 5 * MINUTE_MS;
    await cache.getOrLoad("p1", load);
    await cache.getOrLoad("p2", load);
    expect(load).toHaveBeenCalledTimes(4);
  });

  test("a project whose version cannot be read after a change is read again, and kept the TTL it was given", async () => {
    const cache: PipelineCache<string> = cacheOf();
    const load: jest.Mock = jest.fn().mockResolvedValue("rules");

    await cache.getOrLoad("p1", load);
    written("p2");
    projectVersions.set("p1", null);

    await cache.getOrLoad("p1", load);
    expect(load).toHaveBeenCalledTimes(2);

    // Read without a version: kept a minute, then read again.
    now += MINUTE_MS;
    await cache.getOrLoad("p1", load);
    expect(load).toHaveBeenCalledTimes(2);

    now += 1;
    await cache.getOrLoad("p1", load);
    expect(load).toHaveBeenCalledTimes(3);
  });

  test("while where the kind stands cannot be read, what was read holds a minute from when it was last known current, as before", async () => {
    const cache: PipelineCache<string> = cacheOf();
    const load: jest.Mock = jest.fn().mockResolvedValue("rules");

    await cache.getOrLoad("p1", load);

    // Known current three minutes on.
    now += 3 * MINUTE_MS;
    await cache.getOrLoad("p1", load);
    expect(load).toHaveBeenCalledTimes(1);

    // Valkey stops answering.
    version = null;
    now += MINUTE_MS;
    await cache.getOrLoad("p1", load);
    expect(load).toHaveBeenCalledTimes(1);

    now += 1;
    await cache.getOrLoad("p1", load);
    expect(load).toHaveBeenCalledTimes(2);
    // Nothing is asked of a project's version that cannot be told.
    expect(projectVersionReads).toBe(1);

    // Read again every minute while it lasts.
    now += MINUTE_MS;
    await cache.getOrLoad("p1", load);
    expect(load).toHaveBeenCalledTimes(2);
    now += 1;
    await cache.getOrLoad("p1", load);
    expect(load).toHaveBeenCalledTimes(3);
  });

  test("once where the kind stands can be read again, what was known current only before is read again: a change made meanwhile may not have been told", async () => {
    const cache: PipelineCache<string> = cacheOf();
    const load: jest.Mock = jest
      .fn()
      .mockResolvedValueOnce("rules v1")
      .mockResolvedValueOnce("rules v2");

    await cache.getOrLoad("p1", load);

    // A blip: one batch finds Valkey not answering.
    version = null;
    now += 1000;
    await cache.getOrLoad("p1", load);
    expect(load).toHaveBeenCalledTimes(1);

    // Back, with the same generations: the write made meanwhile never reached Valkey.
    version = { kindGeneration: "k1", everyProjectGeneration: "e1" };
    now += 1000;
    expect(await cache.getOrLoad("p1", load)).toBe("rules v2");
    expect(load).toHaveBeenCalledTimes(2);

    // Then kept again.
    now += 5 * MINUTE_MS;
    expect(await cache.getOrLoad("p1", load)).toBe("rules v2");
    expect(load).toHaveBeenCalledTimes(2);
  });

  test("a load begun before a change is not shared by a batch after it, and stores nothing over the newer read", async () => {
    const cache: PipelineCache<string> = cacheOf();
    const before: Deferred<string> = deferred<string>();
    const load: jest.Mock = jest
      .fn()
      .mockImplementationOnce(() => {
        return before.promise;
      })
      .mockResolvedValueOnce("rules v2");

    const first: Promise<string> = cache.getOrLoad("p1", load);
    await untilSettled();
    expect(load).toHaveBeenCalledTimes(1);

    written("p1");

    expect(await cache.getOrLoad("p1", load)).toBe("rules v2");
    expect(load).toHaveBeenCalledTimes(2);

    // Its own callers get what it read; the cache keeps the newer read.
    before.resolve("rules v1");
    expect(await first).toBe("rules v1");
    expect(await cache.getOrLoad("p1", load)).toBe("rules v2");
    expect(load).toHaveBeenCalledTimes(2);
  });

  test("a load begun under the same version is shared, as before", async () => {
    const cache: PipelineCache<string> = cacheOf();
    const running: Deferred<string> = deferred<string>();
    const load: jest.Mock = jest.fn().mockImplementation(() => {
      return running.promise;
    });

    const first: Promise<string> = cache.getOrLoad("p1", load);
    await untilSettled();
    const second: Promise<string> = cache.getOrLoad("p1", load);
    await untilSettled();

    running.resolve("rules");
    expect(await first).toBe("rules");
    expect(await second).toBe("rules");
    expect(load).toHaveBeenCalledTimes(1);
  });

  test("a write made while a read runs: the read is kept under where things stood before it, so the next batch reads again", async () => {
    const cache: PipelineCache<string> = cacheOf();
    const running: Deferred<string> = deferred<string>();
    const load: jest.Mock = jest
      .fn()
      .mockImplementationOnce(() => {
        return running.promise;
      })
      .mockResolvedValueOnce("rules v2");

    const first: Promise<string> = cache.getOrLoad("p1", load);
    await untilSettled();
    expect(load).toHaveBeenCalledTimes(1);

    // The write lands after the read began; what the read finds may be from before it.
    written("p1");
    running.resolve("rules v1?");
    expect(await first).toBe("rules v1?");

    expect(await cache.getOrLoad("p1", load)).toBe("rules v2");
    expect(load).toHaveBeenCalledTimes(2);
  });

  test("a read again that fails after a change answers what was read last, tried again a few seconds later (#12532)", async () => {
    const cache: PipelineCache<string> = cacheOf();
    const load: jest.Mock = jest
      .fn()
      .mockResolvedValueOnce("rules v1")
      .mockRejectedValueOnce(new Error("Postgres is down"))
      .mockResolvedValueOnce("rules v2");
    jest.spyOn(logger, "warn").mockImplementation(() => {});

    await cache.getOrLoad("p1", load);
    written("p1");

    expect(await cache.getOrLoad("p1", load)).toBe("rules v1");
    expect(load).toHaveBeenCalledTimes(2);

    now += FAILED_READ_RETRY_MS;
    expect(await cache.getOrLoad("p1", load)).toBe("rules v1");
    expect(load).toHaveBeenCalledTimes(2);

    now += 1;
    expect(await cache.getOrLoad("p1", load)).toBe("rules v2");
    expect(load).toHaveBeenCalledTimes(3);
  });

  test("what read more than the kind's own tables is kept the TTL it was given at most, and still read again at once on a change", async () => {
    // Say, a project's drop filters read with whether Security Events reads its logs.
    const cache: PipelineCache<string> = cacheOf((value: string): boolean => {
      return value !== "with more than its own";
    });
    const load: jest.Mock = jest
      .fn()
      .mockResolvedValueOnce("with more than its own")
      .mockResolvedValueOnce("with more than its own")
      .mockResolvedValueOnce("with more than its own")
      .mockResolvedValueOnce("its own only");

    await cache.getOrLoad("p1", load);

    // Nothing of the kind changed, and still read again a minute on.
    now += MINUTE_MS;
    await cache.getOrLoad("p1", load);
    expect(load).toHaveBeenCalledTimes(1);
    now += 1;
    await cache.getOrLoad("p1", load);
    expect(load).toHaveBeenCalledTimes(2);

    // A change of the project's within that minute is read at once.
    written("p1");
    now += 1000;
    await cache.getOrLoad("p1", load);
    expect(load).toHaveBeenCalledTimes(3);

    // What then reads only its kind's own tables is kept while nothing changed.
    written("p1");
    expect(await cache.getOrLoad("p1", load)).toBe("its own only");
    now += 9 * MINUTE_MS;
    expect(await cache.getOrLoad("p1", load)).toBe("its own only");
    expect(load).toHaveBeenCalledTimes(4);
  });

  test("forget() lets a project's go under a version too", async () => {
    const cache: PipelineCache<string> = cacheOf();
    const load: jest.Mock = jest.fn().mockResolvedValue("rules");

    await cache.getOrLoad("p1", load);
    cache.forget("p1");
    await cache.getOrLoad("p1", load);

    expect(load).toHaveBeenCalledTimes(2);
  });

  test("a cache of no kind asks nothing of where a kind stands, and keeps the TTL it was given", async () => {
    const cache: PipelineCache<string> = new PipelineCache<string>(
      10,
      MINUTE_MS,
    );
    const load: jest.Mock = jest.fn().mockResolvedValue("prices");

    await cache.getOrLoad("p1", load);
    now += MINUTE_MS;
    await cache.getOrLoad("p1", load);
    expect(load).toHaveBeenCalledTimes(1);
    now += 1;
    await cache.getOrLoad("p1", load);
    expect(load).toHaveBeenCalledTimes(2);

    expect(TelemetryConfigVersions.getVersion).not.toHaveBeenCalled();
    expect(TelemetryConfigVersions.getProjectVersion).not.toHaveBeenCalled();
  });
});
