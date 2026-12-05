import CacheGenerations from "../../../../Server/Infrastructure/CacheGenerations";
import GlobalCache from "../../../../Server/Infrastructure/GlobalCache";
import Redis from "../../../../Server/Infrastructure/Redis";
import logger from "../../../../Server/Utils/Logger";
import TelemetryConfigVersions, {
  COLUMNS_INGEST_NEVER_READS,
  DEFAULT_PROJECT_VERSION,
  RESEND_AFTER_MS,
  TELEMETRY_CONFIG_TABLES,
  TelemetryConfigKind,
  TelemetryConfigVersion,
} from "../../../../Server/Utils/Telemetry/TelemetryConfigVersions";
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
 * WHEN A PROJECT'S TELEMETRY CONFIGURATION CHANGED (#12534).
 *
 * Every write of a table a telemetry loader reads writes the project's
 * version of its kind to Valkey, then moves the kind's generation; a write
 * that does not say whose project moves the generation of every project of
 * the kind; a write of nothing but a drop filter's counts moves nothing. A
 * server reads where the kind stands (getVersion) and a project's version
 * (getProjectVersion) to know whether what it kept still holds. Valkey is a
 * map here, as RuleSetCache.test.ts keeps it.
 */

const PROJECT: string = "6a000000-0000-4000-8000-00000000c001";
const OTHER_PROJECT: string = "6a000000-0000-4000-8000-00000000c002";

let redis: Map<string, string>;
// Each Valkey call, in order: "get <key>", "set <key>".
let calls: Array<string>;
let now: number;
let isConnected: boolean;
// Keys whose reads, or writes, Valkey does not answer.
let failingReads: Set<string>;
let failingWrites: Set<string>;
let setString: SpyInstance<typeof GlobalCache.setString>;
let setStrings: SpyInstance<typeof GlobalCache.setStrings>;

function versionKey(kind: TelemetryConfigKind, projectId: string): string {
  return `${TelemetryConfigVersions.PROJECT_VERSION_NAMESPACE}-${kind}:${projectId}`;
}

function generationKey(key: string): string {
  return `telemetry-config-generation-${key}`;
}

function writes(): Array<string> {
  return calls.filter((call: string): boolean => {
    return call.startsWith("set ");
  });
}

// What another process reads of a kind, with nothing kept of its own.
async function readByAnotherProcess(
  kind: TelemetryConfigKind,
): Promise<TelemetryConfigVersion> {
  const other: CacheGenerations = new CacheGenerations({
    namespace: "telemetry-config-generation",
    ttlSeconds: 60,
    description: "another process",
  });
  const [kindGeneration, everyProjectGeneration]: [string, string] =
    await Promise.all([other.get(kind), other.get(`${kind}:*`)]);

  return { kindGeneration, everyProjectGeneration };
}

// Let what a timer started run to its end.
async function settle(): Promise<void> {
  for (let turn: number = 0; turn < 100; turn++) {
    await Promise.resolve();
  }
}

beforeEach(() => {
  redis = new Map<string, string>();
  calls = [];
  now = 1_000_000;
  isConnected = true;
  failingReads = new Set<string>();
  failingWrites = new Set<string>();

  TelemetryConfigVersions.clear();

  jest.spyOn(Date, "now").mockImplementation((): number => {
    return now;
  });
  jest.spyOn(Redis, "isConnected").mockImplementation((): boolean => {
    return isConnected;
  });
  jest.spyOn(Redis, "getClient").mockReturnValue(null);

  for (const level of ["debug", "info", "warn", "error"] as const) {
    jest.spyOn(logger, level).mockImplementation((): never => {
      return undefined as never;
    });
  }

  jest
    .spyOn(GlobalCache, "getString")
    .mockImplementation(
      async (namespace: string, key: string): Promise<string | null> => {
        const full: string = `${namespace}-${key}`;
        calls.push(`get ${full}`);

        if (!isConnected || failingReads.has(full)) {
          throw new Error("Valkey did not answer");
        }

        return redis.get(full) ?? null;
      },
    );

  setString = jest
    .spyOn(GlobalCache, "setString")
    .mockImplementation(
      async (namespace: string, key: string, value: string): Promise<void> => {
        const full: string = `${namespace}-${key}`;
        calls.push(`set ${full}`);

        if (!isConnected || failingWrites.has(full)) {
          throw new Error("Valkey did not answer");
        }

        redis.set(full, value);
      },
    );

  setStrings = jest
    .spyOn(GlobalCache, "setStrings")
    .mockImplementation(
      async (
        namespace: string,
        entries: Array<{ key: string; value: string }>,
      ): Promise<void> => {
        for (const entry of entries) {
          const full: string = `${namespace}-${entry.key}`;
          calls.push(`set ${full}`);

          if (!isConnected || failingWrites.has(full)) {
            throw new Error("Valkey did not answer");
          }
        }

        for (const entry of entries) {
          redis.set(`${namespace}-${entry.key}`, entry.value);
        }
      },
    );
});

afterEach(() => {
  TelemetryConfigVersions.clear();
  jest.restoreAllMocks();
  jest.useRealTimers();
});

describe("the tables a loader reads", () => {
  test("each has its kind: a pipeline's processors are its pipelines'", () => {
    expect(TELEMETRY_CONFIG_TABLES).toEqual({
      LogPipeline: TelemetryConfigKind.LogPipelines,
      LogPipelineProcessor: TelemetryConfigKind.LogPipelines,
      LogDropFilter: TelemetryConfigKind.LogDropFilters,
      LogScrubRule: TelemetryConfigKind.LogScrubRules,
      TracePipeline: TelemetryConfigKind.TracePipelines,
      TracePipelineProcessor: TelemetryConfigKind.TracePipelines,
      TraceDropFilter: TelemetryConfigKind.TraceDropFilters,
      TraceScrubRule: TelemetryConfigKind.TraceScrubRules,
      MetricPipelineRule: TelemetryConfigKind.MetricPipelineRules,
      LlmModelPrice: TelemetryConfigKind.LlmModelPrices,
    });

    // Every kind is read by a table.
    expect(new Set(Object.values(TELEMETRY_CONFIG_TABLES))).toEqual(
      new Set(Object.values(TelemetryConfigKind)),
    );
  });

  test.each([["LogScrubRule"], ["TracePipelineProcessor"], ["LlmModelPrice"]])(
    "%s is one",
    (tableName: string) => {
      expect(TelemetryConfigVersions.getKindOfTable(tableName)).toBe(
        TELEMETRY_CONFIG_TABLES[tableName],
      );
    },
  );

  test.each([["Monitor"], ["Log"], ["constructor"], ["toString"], [""]])(
    "%p is not",
    (tableName: string) => {
      expect(TelemetryConfigVersions.getKindOfTable(tableName)).toBeNull();
    },
  );

  test("nor is a write of no table", () => {
    expect(TelemetryConfigVersions.getKindOfTable(null)).toBeNull();
    expect(TelemetryConfigVersions.getKindOfTable(undefined)).toBeNull();
  });
});

describe("a write of a project's configuration", () => {
  const kind: TelemetryConfigKind = TelemetryConfigKind.LogScrubRules;

  test("writes the project's version, then moves the kind's generation", async () => {
    await TelemetryConfigVersions.afterCreate({
      tableName: "LogScrubRule",
      row: { projectId: PROJECT, name: "Card numbers" },
    });

    expect(calls).toEqual([
      `set ${versionKey(kind, PROJECT)}`,
      `set ${generationKey(kind)}`,
    ]);
    expect(redis.get(versionKey(kind, PROJECT))).toMatch(/\S/);
    expect(redis.get(generationKey(kind))).toMatch(/\S/);
    // Not every project's.
    expect(redis.has(generationKey(`${kind}:*`))).toBe(false);
  });

  test("both are kept in Valkey a day: many times what any server keeps under them", async () => {
    await TelemetryConfigVersions.afterCreate({
      tableName: "LogScrubRule",
      row: { projectId: PROJECT },
    });

    expect(TelemetryConfigVersions.GENERATION_TTL_SECONDS).toBe(24 * 60 * 60);
    expect(setStrings.mock.calls[0]![2]).toEqual({
      expiresInSeconds: 24 * 60 * 60,
    });
    expect(setString.mock.calls[0]![3]).toEqual({
      expiresInSeconds: 24 * 60 * 60,
    });
  });

  test("this process sees the change at once, and another once its read runs out", async () => {
    const before: TelemetryConfigVersion | null =
      await TelemetryConfigVersions.getVersion(kind);
    const otherBefore: TelemetryConfigVersion =
      await readByAnotherProcess(kind);

    await TelemetryConfigVersions.afterUpdate({
      tableName: "LogScrubRule",
      rows: [{ _id: "r1", projectId: PROJECT }],
      written: { isEnabled: false },
    });

    const after: TelemetryConfigVersion | null =
      await TelemetryConfigVersions.getVersion(kind);

    expect(before).not.toBeNull();
    expect(after).not.toBeNull();
    expect(after!.kindGeneration).not.toBe(before!.kindGeneration);
    expect(after!.everyProjectGeneration).toBe(before!.everyProjectGeneration);
    expect(TelemetryConfigVersions.isSameVersion(before, after)).toBe(false);

    // Another process reads Valkey: the new generation is there.
    now += CacheGenerations.SHARED_READ_TTL_MS + 1;
    const otherAfter: TelemetryConfigVersion = await readByAnotherProcess(kind);
    expect(otherAfter.kindGeneration).not.toBe(otherBefore.kindGeneration);
    expect(otherAfter.everyProjectGeneration).toBe(
      otherBefore.everyProjectGeneration,
    );
  });

  test("the project's version moves; another project's does not", async () => {
    expect(await TelemetryConfigVersions.getProjectVersion(kind, PROJECT)).toBe(
      DEFAULT_PROJECT_VERSION,
    );

    await TelemetryConfigVersions.afterDelete({
      tableName: "LogScrubRule",
      rows: [{ _id: "r1", projectId: PROJECT }],
    });

    const moved: string | null =
      await TelemetryConfigVersions.getProjectVersion(kind, PROJECT);

    expect(moved).not.toBe(DEFAULT_PROJECT_VERSION);
    expect(moved).toBe(redis.get(versionKey(kind, PROJECT)));
    expect(
      await TelemetryConfigVersions.getProjectVersion(kind, OTHER_PROJECT),
    ).toBe(DEFAULT_PROJECT_VERSION);

    // And again with the next write.
    await TelemetryConfigVersions.afterUpdate({
      tableName: "LogScrubRule",
      rows: [{ _id: "r2", projectId: PROJECT }],
    });

    expect(
      await TelemetryConfigVersions.getProjectVersion(kind, PROJECT),
    ).not.toBe(moved);
  });

  test("an update of rows of two projects moves both versions, and the generation once", async () => {
    await TelemetryConfigVersions.afterUpdate({
      tableName: "LogScrubRule",
      rows: [
        { _id: "r1", projectId: PROJECT },
        { _id: "r2", projectId: OTHER_PROJECT.toUpperCase() },
        { _id: "r3", projectId: PROJECT },
      ],
    });

    expect(calls).toEqual([
      `set ${versionKey(kind, PROJECT)}`,
      `set ${versionKey(kind, OTHER_PROJECT)}`,
      `set ${generationKey(kind)}`,
    ]);
  });

  test("an update that moves a row to another project moves that project's version too", async () => {
    await TelemetryConfigVersions.afterUpdate({
      tableName: "LogScrubRule",
      rows: [{ _id: "r1", projectId: PROJECT }],
      written: { projectId: OTHER_PROJECT },
    });

    expect(redis.has(versionKey(kind, PROJECT))).toBe(true);
    expect(redis.has(versionKey(kind, OTHER_PROJECT))).toBe(true);
  });

  test("a project held as an ObjectID is read as its id", async () => {
    await TelemetryConfigVersions.afterCreate({
      tableName: "LogScrubRule",
      row: {
        projectId: {
          toString: (): string => {
            return PROJECT;
          },
        },
      },
    });

    expect(redis.has(versionKey(kind, PROJECT))).toBe(true);
  });

  test("an update that matched no row writes nothing", async () => {
    await TelemetryConfigVersions.afterUpdate({
      tableName: "LogScrubRule",
      rows: [],
      written: { isEnabled: true },
    });

    expect(calls).toEqual([]);
  });

  test("a processor is its pipelines' kind", async () => {
    await TelemetryConfigVersions.afterCreate({
      tableName: "TracePipelineProcessor",
      row: { projectId: PROJECT },
    });

    expect(calls).toEqual([
      `set ${versionKey(TelemetryConfigKind.TracePipelines, PROJECT)}`,
      `set ${generationKey(TelemetryConfigKind.TracePipelines)}`,
    ]);
  });

  test("a write of another table writes nothing", async () => {
    await TelemetryConfigVersions.afterCreate({
      tableName: "Monitor",
      row: { projectId: PROJECT },
    });
    await TelemetryConfigVersions.afterUpdate({
      tableName: "Log",
      rows: [{ projectId: PROJECT }],
    });
    await TelemetryConfigVersions.afterDelete({
      tableName: undefined,
      rows: [{ projectId: PROJECT }],
    });
    await TelemetryConfigVersions.afterWriteWithoutHooks({
      tableName: "Incident",
      written: { title: "x" },
    });

    expect(calls).toEqual([]);
  });
});

describe("a write of nothing but what ingest keeps counting", () => {
  test("is a drop filter's count of what it dropped, and when", () => {
    expect(Array.from(COLUMNS_INGEST_NEVER_READS).sort()).toEqual([
      "droppedCount",
      "lastDroppedAt",
    ]);
  });

  test.each([["LogDropFilter"], ["TraceDropFilter"]])(
    "%s: the counts every server flushes every few seconds, with no hooks, move nothing",
    async (tableName: string) => {
      await TelemetryConfigVersions.afterWriteWithoutHooks({
        tableName: tableName,
        // As atomicAddToColumnsByIdWithoutHooks hands it over: add, then set.
        written: { droppedCount: 120, lastDroppedAt: new Date(now) },
      });
      await TelemetryConfigVersions.afterWriteWithoutHooks({
        tableName: tableName,
        written: { droppedCount: 3 },
      });

      expect(calls).toEqual([]);
    },
  );

  test("nor an update of them alone", async () => {
    await TelemetryConfigVersions.afterUpdate({
      tableName: "LogDropFilter",
      rows: [{ _id: "f1", projectId: PROJECT }],
      written: { droppedCount: 0, lastDroppedAt: undefined },
    });

    expect(calls).toEqual([]);
  });

  test("a write of them and anything else is a change", async () => {
    await TelemetryConfigVersions.afterWriteWithoutHooks({
      tableName: "LogDropFilter",
      written: { droppedCount: 1, filterQuery: "severityText = 'DEBUG'" },
    });

    expect(writes()).toEqual([
      `set ${generationKey(`${TelemetryConfigKind.LogDropFilters}:*`)}`,
    ]);
  });

  test("a write that says nothing of what it wrote may have written anything", async () => {
    await TelemetryConfigVersions.afterWriteWithoutHooks({
      tableName: "TraceDropFilter",
      written: {},
    });
    await TelemetryConfigVersions.afterWriteWithoutHooks({
      tableName: "TraceScrubRule",
      written: undefined,
    });

    expect(writes()).toEqual([
      `set ${generationKey(`${TelemetryConfigKind.TraceDropFilters}:*`)}`,
      `set ${generationKey(`${TelemetryConfigKind.TraceScrubRules}:*`)}`,
    ]);
  });
});

describe("a write that does not say whose project", () => {
  const kind: TelemetryConfigKind = TelemetryConfigKind.LogDropFilters;

  test("a column written by id moves every project's generation of the kind", async () => {
    const before: TelemetryConfigVersion | null =
      await TelemetryConfigVersions.getVersion(kind);

    await TelemetryConfigVersions.afterWriteWithoutHooks({
      tableName: "LogDropFilter",
      written: { sortOrder: 3 },
    });

    expect(writes()).toEqual([`set ${generationKey(`${kind}:*`)}`]);

    const after: TelemetryConfigVersion | null =
      await TelemetryConfigVersions.getVersion(kind);
    expect(after!.everyProjectGeneration).not.toBe(
      before!.everyProjectGeneration,
    );
    expect(after!.kindGeneration).toBe(before!.kindGeneration);
  });

  test("a row whose project is not known does too", async () => {
    await TelemetryConfigVersions.afterUpdate({
      tableName: "LogDropFilter",
      rows: [{ _id: "r1", projectId: PROJECT }, { _id: "r2" }],
    });

    expect(calls).toEqual([`set ${generationKey(`${kind}:*`)}`]);
  });

  test("a project's version Valkey did not take does too, and says so", async () => {
    failingWrites.add(versionKey(kind, PROJECT));

    await TelemetryConfigVersions.afterCreate({
      tableName: "LogDropFilter",
      row: { projectId: PROJECT },
    });

    expect(calls).toEqual([
      `set ${versionKey(kind, PROJECT)}`,
      `set ${generationKey(`${kind}:*`)}`,
    ]);
    expect(redis.has(generationKey(kind))).toBe(false);
    expect(logger.warn).toHaveBeenCalledWith(
      expect.stringContaining(
        "Valkey did not take which projects' log-drop-filters changed, so every project's log-drop-filters is read again",
      ),
    );
  });

  test("a hook that cannot tell never throws", async () => {
    isConnected = false;

    await expect(
      TelemetryConfigVersions.afterCreate({
        tableName: "LogDropFilter",
        row: { projectId: PROJECT },
      }),
    ).resolves.toBeUndefined();
    await expect(
      TelemetryConfigVersions.afterWriteWithoutHooks({
        tableName: "LogDropFilter",
        written: {},
      }),
    ).resolves.toBeUndefined();
  });
});

describe("where a kind stands, as a server reads it", () => {
  const kind: TelemetryConfigKind = TelemetryConfigKind.MetricPipelineRules;

  test("is not known while Valkey is not connected: nothing is asked of it", async () => {
    isConnected = false;

    expect(await TelemetryConfigVersions.getVersion(kind)).toBeNull();
    expect(calls).toEqual([]);
  });

  test("is not known while Valkey does not answer", async () => {
    failingReads.add(generationKey(kind));

    expect(await TelemetryConfigVersions.getVersion(kind)).toBeNull();
  });

  test("is not known while the generation of every project cannot be read", async () => {
    failingReads.add(generationKey(`${kind}:*`));

    expect(await TelemetryConfigVersions.getVersion(kind)).toBeNull();
  });

  test("is known again once Valkey answers", async () => {
    failingReads.add(generationKey(kind));
    expect(await TelemetryConfigVersions.getVersion(kind)).toBeNull();

    failingReads.clear();
    now += CacheGenerations.SHARED_READ_TTL_MS + 1;

    expect(await TelemetryConfigVersions.getVersion(kind)).not.toBeNull();
  });

  test("is read from Valkey once a second at most, not by every batch", async () => {
    const first: TelemetryConfigVersion | null =
      await TelemetryConfigVersions.getVersion(kind);

    for (let batch: number = 0; batch < 50; batch++) {
      expect(await TelemetryConfigVersions.getVersion(kind)).toEqual(first);
    }

    // Two keys a kind, read once.
    expect(calls).toHaveLength(2);
  });

  test("a change made by another process is seen once this process's read runs out", async () => {
    const before: TelemetryConfigVersion | null =
      await TelemetryConfigVersions.getVersion(kind);

    // Another process's write.
    redis.set(generationKey(kind), "another-process-token");

    expect(await TelemetryConfigVersions.getVersion(kind)).toEqual(before);

    now += CacheGenerations.SHARED_READ_TTL_MS + 1;

    const after: TelemetryConfigVersion | null =
      await TelemetryConfigVersions.getVersion(kind);
    expect(after!.kindGeneration).toContain("another-process-token");
    expect(TelemetryConfigVersions.isSameVersion(before, after)).toBe(false);
  });

  test("two versions are the same only when both generations are", () => {
    const version: TelemetryConfigVersion = {
      kindGeneration: "a.0",
      everyProjectGeneration: "b.0",
    };

    expect(TelemetryConfigVersions.isSameVersion(version, { ...version })).toBe(
      true,
    );
    expect(
      TelemetryConfigVersions.isSameVersion(version, {
        ...version,
        kindGeneration: "c.0",
      }),
    ).toBe(false);
    expect(
      TelemetryConfigVersions.isSameVersion(version, {
        ...version,
        everyProjectGeneration: "c.0",
      }),
    ).toBe(false);
    expect(TelemetryConfigVersions.isSameVersion(version, null)).toBe(false);
    expect(TelemetryConfigVersions.isSameVersion(null, undefined)).toBe(true);
  });
});

describe("a project's version, as a server reads it", () => {
  const kind: TelemetryConfigKind = TelemetryConfigKind.LlmModelPrices;

  test("is read from Valkey itself every time it is asked", async () => {
    redis.set(versionKey(kind, PROJECT), "v1");

    expect(await TelemetryConfigVersions.getProjectVersion(kind, PROJECT)).toBe(
      "v1",
    );

    redis.set(versionKey(kind, PROJECT), "v2");

    expect(await TelemetryConfigVersions.getProjectVersion(kind, PROJECT)).toBe(
      "v2",
    );
  });

  test("callers that ask together share one read", async () => {
    redis.set(versionKey(kind, PROJECT), "v1");

    const answers: Array<string | null> = await Promise.all(
      Array.from({ length: 20 }, (): Promise<string | null> => {
        return TelemetryConfigVersions.getProjectVersion(kind, PROJECT);
      }),
    );

    expect(new Set(answers)).toEqual(new Set(["v1"]));
    expect(calls).toEqual([`get ${versionKey(kind, PROJECT)}`]);
  });

  test("is not known when it cannot be read", async () => {
    failingReads.add(versionKey(kind, PROJECT));

    expect(
      await TelemetryConfigVersions.getProjectVersion(kind, PROJECT),
    ).toBeNull();
  });

  test("a project id is read in lower case, as it is written", async () => {
    redis.set(versionKey(kind, PROJECT), "v1");

    expect(
      await TelemetryConfigVersions.getProjectVersion(
        kind,
        PROJECT.toUpperCase(),
      ),
    ).toBe("v1");
  });
});

describe("a change Valkey did not take", () => {
  const kind: TelemetryConfigKind = TelemetryConfigKind.TraceScrubRules;

  test("a change Valkey took leaves nothing to tell again", async () => {
    jest.useFakeTimers({ doNotFake: ["Date"] });

    await TelemetryConfigVersions.afterCreate({
      tableName: "TraceScrubRule",
      row: { projectId: PROJECT },
    });

    expect(jest.getTimerCount()).toBe(0);
  });

  test("counts in this process at once, and is told to Valkey once it answers, by a server that never reads it", async () => {
    jest.useFakeTimers({ doNotFake: ["Date"] });

    const before: TelemetryConfigVersion | null =
      await TelemetryConfigVersions.getVersion(kind);
    const otherBefore: TelemetryConfigVersion =
      await readByAnotherProcess(kind);

    // Valkey takes the project's version, but not the generation.
    failingWrites.add(generationKey(kind));

    await TelemetryConfigVersions.afterCreate({
      tableName: "TraceScrubRule",
      row: { projectId: PROJECT },
    });

    expect(redis.has(generationKey(kind))).toBe(false);
    expect(jest.getTimerCount()).toBe(1);

    // Here it counts at once.
    const here: TelemetryConfigVersion | null =
      await TelemetryConfigVersions.getVersion(kind);
    expect(here!.kindGeneration).not.toBe(before!.kindGeneration);

    // Valkey answers again; this server reads nothing of the kind meanwhile.
    failingWrites.clear();
    now += RESEND_AFTER_MS[0]!;
    jest.advanceTimersByTime(RESEND_AFTER_MS[0]!);
    await settle();

    // Every other server now hears of it, and nothing more is read.
    expect(redis.get(generationKey(kind))).toMatch(/\S/);
    expect(jest.getTimerCount()).toBe(0);

    now += CacheGenerations.SHARED_READ_TTL_MS + 1;
    const otherAfter: TelemetryConfigVersion = await readByAnotherProcess(kind);
    expect(otherAfter.kindGeneration).not.toBe(otherBefore.kindGeneration);
  });

  test("is tried again a bounded number of times while Valkey takes nothing, then left to what servers keep running out", async () => {
    jest.useFakeTimers({ doNotFake: ["Date"] });

    failingWrites.add(generationKey(kind));

    await TelemetryConfigVersions.afterCreate({
      tableName: "TraceScrubRule",
      row: { projectId: PROJECT },
    });

    const generationWrites: () => number = (): number => {
      return calls.filter((call: string): boolean => {
        return call === `set ${generationKey(kind)}`;
      }).length;
    };

    expect(generationWrites()).toBe(1);

    for (const delay of RESEND_AFTER_MS) {
      expect(jest.getTimerCount()).toBe(1);
      now += delay;
      jest.advanceTimersByTime(delay);
      await settle();
    }

    // The change's own write, and one for each read again.
    expect(generationWrites()).toBe(1 + RESEND_AFTER_MS.length);
    expect(jest.getTimerCount()).toBe(0);

    // Nothing more after the last, however long.
    now += 60 * 60 * 1000;
    jest.advanceTimersByTime(60 * 60 * 1000);
    await settle();

    expect(generationWrites()).toBe(1 + RESEND_AFTER_MS.length);
    // Bounded: within what a server keeps unchanged at most.
    expect(
      RESEND_AFTER_MS.reduce((total: number, delay: number): number => {
        return total + delay;
      }, 0),
    ).toBeLessThan(10 * 60 * 1000);
  });

  test("a newer change starts the reads over, and one for each key at most", async () => {
    jest.useFakeTimers({ doNotFake: ["Date"] });

    failingWrites.add(generationKey(kind));

    await TelemetryConfigVersions.afterCreate({
      tableName: "TraceScrubRule",
      row: { projectId: PROJECT },
    });
    await TelemetryConfigVersions.afterCreate({
      tableName: "TraceScrubRule",
      row: { projectId: OTHER_PROJECT },
    });

    expect(jest.getTimerCount()).toBe(1);
  });

  test("clear() stops the reads still to come", async () => {
    jest.useFakeTimers({ doNotFake: ["Date"] });

    failingWrites.add(generationKey(kind));

    await TelemetryConfigVersions.afterCreate({
      tableName: "TraceScrubRule",
      row: { projectId: PROJECT },
    });

    expect(jest.getTimerCount()).toBe(1);

    TelemetryConfigVersions.clear();

    expect(jest.getTimerCount()).toBe(0);
  });
});
