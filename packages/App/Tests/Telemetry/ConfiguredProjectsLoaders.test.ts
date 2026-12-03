/*
 * PasswordHash has a known, pre-existing TS5.9 compile failure under
 * ts-jest (Buffer vs BinaryLike) that breaks every suite whose import
 * graph reaches it. Nothing here touches password hashing.
 */
jest.mock("Common/Server/Utils/PasswordHash", () => {
  return {
    __esModule: true,
    default: class PasswordHashStub {},
  };
});

/*
 * Each loader's one read of a project's own rows is DatabaseService.findBy:
 * stubbed and counted, by model. The base-class no-ops are what ~100
 * service constructors call when billing is on, as CI runs.
 */
jest.mock("Common/Server/Services/DatabaseService", () => {
  return {
    __esModule: true,
    default: class DatabaseServiceStub {
      public constructor(private readonly modelType: unknown) {}

      public hardDeleteItemsOlderThanInDays(): void {
        // no-op: retention config.
      }

      public setDoNotAllowDelete(): void {
        // no-op: delete-permission config.
      }

      public keepRowsOnDeleteByQuery(): void {
        // no-op: the rows a delete by query keeps.
      }

      public findBy(...args: Array<unknown>): Promise<Array<unknown>> {
        return mockFindBy(this.modelType, ...args);
      }

      // What ConfiguredProjects reads which projects have a kind with.
      public getRepository(): unknown {
        return mockGetRepository(this.modelType);
      }
    },
  };
});

import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import LlmModelPriceService from "../../FeatureSet/Telemetry/Services/LlmModelPriceService";
import LogDropFilterService from "../../FeatureSet/Telemetry/Services/LogDropFilterService";
import LogPipelineService, {
  LoadedPipeline,
} from "../../FeatureSet/Telemetry/Services/LogPipelineService";
import LogScrubRuleService from "../../FeatureSet/Telemetry/Services/LogScrubRuleService";
import MetricPipelineRuleService, {
  MetricRulesForProject,
} from "../../FeatureSet/Telemetry/Services/MetricPipelineRuleService";
import TraceDropFilterService from "../../FeatureSet/Telemetry/Services/TraceDropFilterService";
import TracePipelineService, {
  LoadedTracePipeline,
} from "../../FeatureSet/Telemetry/Services/TracePipelineService";
import TraceScrubRuleService from "../../FeatureSet/Telemetry/Services/TraceScrubRuleService";
import PipelineCache, {
  FAILED_READ_RETRY_MS,
} from "../../FeatureSet/Telemetry/Utils/PipelineCache";
import ConfiguredProjects, {
  CONFIGURED_PROJECTS_MAX_STALE_MS,
  CONFIGURED_PROJECTS_TTL_MS,
  ConfigModelType,
} from "../../FeatureSet/Telemetry/Utils/ConfiguredProjects";
import {
  ScrubRulesUnreadableError,
  isScrubRulesUnreadable,
} from "../../FeatureSet/Telemetry/Utils/ScrubRulesUnreadable";
import LlmModelPrice from "Common/Models/DatabaseModels/LlmModelPrice";
import LogDropFilter from "Common/Models/DatabaseModels/LogDropFilter";
import LogPipeline from "Common/Models/DatabaseModels/LogPipeline";
import LogPipelineProcessor from "Common/Models/DatabaseModels/LogPipelineProcessor";
import LogScrubRule from "Common/Models/DatabaseModels/LogScrubRule";
import MetricPipelineRule from "Common/Models/DatabaseModels/MetricPipelineRule";
import TraceDropFilter from "Common/Models/DatabaseModels/TraceDropFilter";
import TracePipeline from "Common/Models/DatabaseModels/TracePipeline";
import TracePipelineProcessor from "Common/Models/DatabaseModels/TracePipelineProcessor";
import TraceScrubRule from "Common/Models/DatabaseModels/TraceScrubRule";
import logger from "Common/Server/Utils/Logger";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import DatabaseNotConnectedException from "Common/Types/Exception/DatabaseNotConnectedException";
import LIMIT_MAX from "Common/Types/Database/LimitMax";
import { JSONObject } from "Common/Types/JSON";
import LogDropFilterAction from "Common/Types/Log/LogDropFilterAction";
import LogPipelineProcessorType from "Common/Types/Log/LogPipelineProcessorType";
import ObjectID from "Common/Types/ObjectID";

/*
 * A PROJECT'S TELEMETRY CONFIGURATION IS READ ONLY WHEN IT HAS ONE (#12281).
 *
 * Every ingest batch asks for its project's pipelines, drop filters, scrub
 * rules, metric pipeline rules and LLM model prices. Each loader read a
 * project's on its own once a minute on every server, though most projects
 * have none: which projects have an enabled row of each kind is now read
 * with one query for every project (ConfiguredProjects), a project not in
 * it gets none with no query, overlapping loads of a project share one
 * read, and a project's pipelines' processors are read with one query.
 */

type FindByArgs = {
  query: JSONObject;
  skip: number;
  limit: number;
  sort: JSONObject;
  select: JSONObject;
  props: JSONObject;
};

interface FindByCall {
  modelType: unknown;
  args: FindByArgs;
}

const findByCalls: Array<FindByCall> = [];

/*
 * The repository the real read of which projects have a kind asks: none -
 * Postgres not connected - unless a test gives one.
 */
let repositoryOf: ((modelType: unknown) => unknown) | null = null;

const mockGetRepository: (modelType: unknown) => unknown = (
  modelType: unknown,
): unknown => {
  if (!repositoryOf) {
    throw new DatabaseNotConnectedException();
  }

  return repositoryOf(modelType);
};
let rowsOf: (modelType: unknown, args: FindByArgs) => Array<unknown>;
let findByDelayMs: number = 0;

const mockFindBy: (
  modelType: unknown,
  ...args: Array<unknown>
) => Promise<Array<unknown>> = async (
  modelType: unknown,
  ...args: Array<unknown>
): Promise<Array<unknown>> => {
  const findBy: FindByArgs = args[0] as FindByArgs;
  findByCalls.push({ modelType, args: findBy });

  if (findByDelayMs > 0) {
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, findByDelayMs);
    });
  }

  return rowsOf(modelType, findBy);
};

// How long each loader keeps a project's own configuration, as before.
const PROJECT_CONFIG_TTL_MS: number = 60_000;

// Lets what was started in the background - a set read again - end.
async function settle(): Promise<void> {
  await new Promise<void>((resolve: () => void) => {
    setImmediate(resolve);
  });
}

// The ids a QueryHelper.any() operator asks for.
function inValues(operator: unknown): Array<string> {
  const parameters: Record<string, Array<string>> = (
    operator as { _objectLiteralParameters: Record<string, Array<string>> }
  )._objectLiteralParameters;

  expect(Object.keys(parameters)).toHaveLength(1);

  return Object.values(parameters)[0]!;
}

// Which projects have an enabled row of each model, as the next set read finds.
let configured: Map<unknown, Array<string>>;
let setReads: Array<unknown>;
let setReadFails: boolean;

let now: number;
const T0: number = 1_800_000_000_000;

function queriesOf(modelType: unknown): number {
  return findByCalls.filter((call: FindByCall): boolean => {
    return call.modelType === modelType;
  }).length;
}

function readsOf(modelType: unknown): number {
  return setReads.filter((read: unknown): boolean => {
    return read === modelType;
  }).length;
}

function configure(modelType: unknown, ...projects: Array<ObjectID>): void {
  configured.set(
    modelType,
    projects.map((project: ObjectID): string => {
      return project.toString();
    }),
  );
}

// One enabled row of each kind, as a project with every kind holds them.
function rowsOfEveryKind(modelType: unknown, args: FindByArgs): Array<unknown> {
  if (modelType === LogDropFilter || modelType === TraceDropFilter) {
    return [
      {
        _id: ObjectID.generate().toString(),
        name: "drop debug lines",
        filterQuery: "body LIKE 'debug'",
        action: LogDropFilterAction.Drop,
        sortOrder: 1,
      },
    ];
  }

  if (modelType === LogScrubRule || modelType === TraceScrubRule) {
    return [{ name: "emails", patternType: "email", scrubAction: "mask" }];
  }

  if (modelType === MetricPipelineRule) {
    return [{ _id: ObjectID.generate().toString(), sortOrder: 1 }];
  }

  if (modelType === LlmModelPrice) {
    return [
      {
        modelPrefix: "gpt-4o",
        inputPricePerMillionTokensInUSD: 2.5,
        outputPricePerMillionTokensInUSD: 10,
      },
    ];
  }

  if (modelType === LogPipeline || modelType === TracePipeline) {
    return [
      {
        _id: "pipeline-1",
        name: "parse",
        filterQuery: "",
        sortOrder: 1,
      },
    ];
  }

  if (modelType === LogPipelineProcessor) {
    return [
      {
        _id: "processor-1",
        name: "severity",
        processorType: LogPipelineProcessorType.SeverityRemapper,
        configuration: {},
        sortOrder: 1,
        logPipelineId: inValues(args.query["logPipelineId"])[0],
      },
    ];
  }

  if (modelType === TracePipelineProcessor) {
    return [
      {
        _id: "processor-1",
        name: "status",
        processorType: "StatusRemapper",
        configuration: {},
        sortOrder: 1,
        tracePipelineId: inValues(args.query["tracePipelineId"])[0],
      },
    ];
  }

  return [];
}

interface Loader {
  kind: string;
  modelType: ConfigModelType;
  // The models its read of a project queries: a pipeline's processors too.
  queried: Array<unknown>;
  load: (projectId: ObjectID) => Promise<unknown>;
  isNone: (loaded: unknown) => boolean;
}

function isEmptyArray(loaded: unknown): boolean {
  return Array.isArray(loaded) && loaded.length === 0;
}

const LOADERS: Array<Loader> = [
  {
    kind: "log pipelines",
    modelType: LogPipeline,
    queried: [LogPipeline, LogPipelineProcessor],
    load: (projectId: ObjectID): Promise<unknown> => {
      return LogPipelineService.loadPipelines(projectId);
    },
    isNone: isEmptyArray,
  },
  {
    kind: "log drop filters",
    modelType: LogDropFilter,
    queried: [LogDropFilter],
    load: (projectId: ObjectID): Promise<unknown> => {
      return LogDropFilterService.loadDropFilters(projectId);
    },
    isNone: isEmptyArray,
  },
  {
    kind: "log scrub rules",
    modelType: LogScrubRule,
    queried: [LogScrubRule],
    load: (projectId: ObjectID): Promise<unknown> => {
      return LogScrubRuleService.loadScrubRules(projectId);
    },
    isNone: isEmptyArray,
  },
  {
    kind: "trace pipelines",
    modelType: TracePipeline,
    queried: [TracePipeline, TracePipelineProcessor],
    load: (projectId: ObjectID): Promise<unknown> => {
      return TracePipelineService.loadPipelines(projectId);
    },
    isNone: isEmptyArray,
  },
  {
    kind: "trace drop filters",
    modelType: TraceDropFilter,
    queried: [TraceDropFilter],
    load: (projectId: ObjectID): Promise<unknown> => {
      return TraceDropFilterService.loadDropFilters(projectId);
    },
    isNone: isEmptyArray,
  },
  {
    kind: "trace scrub rules",
    modelType: TraceScrubRule,
    queried: [TraceScrubRule],
    load: (projectId: ObjectID): Promise<unknown> => {
      return TraceScrubRuleService.loadScrubRules(projectId);
    },
    isNone: isEmptyArray,
  },
  {
    kind: "metric pipeline rules",
    modelType: MetricPipelineRule,
    queried: [MetricPipelineRule],
    load: (projectId: ObjectID): Promise<unknown> => {
      return MetricPipelineRuleService.loadRules(projectId);
    },
    isNone: (loaded: unknown): boolean => {
      const rules: MetricRulesForProject = loaded as MetricRulesForProject;
      return (
        rules.projectRules.length === 0 && rules.rulesByServiceId.size === 0
      );
    },
  },
  {
    kind: "LLM model prices",
    modelType: LlmModelPrice,
    queried: [LlmModelPrice],
    load: (projectId: ObjectID): Promise<unknown> => {
      return LlmModelPriceService.loadModelPrices(projectId);
    },
    isNone: isEmptyArray,
  },
];

beforeEach(() => {
  findByCalls.length = 0;
  repositoryOf = null;
  findByDelayMs = 0;
  rowsOf = rowsOfEveryKind;
  configured = new Map();
  setReads = [];
  setReadFails = false;
  now = T0;

  ConfiguredProjects.clearAll();
  MetricPipelineRuleService.clearCache();
  // Every loader's projects, and when it last logged a read that failed.
  PipelineCache.clearAll();

  jest.spyOn(Date, "now").mockImplementation((): number => {
    return now;
  });
  jest
    .spyOn(ConfiguredProjects, "readProjectIds")
    .mockImplementation(async (modelType: unknown): Promise<Set<string>> => {
      setReads.push(modelType);

      if (setReadFails) {
        throw new Error("could not read the set");
      }

      return new Set<string>(configured.get(modelType) || []);
    });
});

afterEach(() => {
  jest.restoreAllMocks();
  ConfiguredProjects.clearAll();
});

describe("a project with no configuration", () => {
  test("is never read on its own: one read of each kind's projects serves every project", async () => {
    const projects: Array<ObjectID> = Array.from({ length: 50 }, () => {
      return ObjectID.generate();
    });

    for (let batch: number = 0; batch < 3; batch++) {
      for (const project of projects) {
        for (const loader of LOADERS) {
          expect(loader.isNone(await loader.load(project))).toBe(true);
        }
      }
    }

    expect(findByCalls).toHaveLength(0);

    for (const loader of LOADERS) {
      expect(readsOf(loader.modelType)).toBe(1);
    }
  });

  test("each kind's projects are read about once a minute, however many batches ask", async () => {
    const project: ObjectID = ObjectID.generate();

    for (let second: number = 0; second <= 180; second += 1) {
      now = T0 + second * 1000;

      for (const loader of LOADERS) {
        await loader.load(project);
      }
    }

    // At 0 s, then at 55, 110 and 165 s: each read is good for 55 seconds.
    for (const loader of LOADERS) {
      expect(readsOf(loader.modelType)).toBe(4);
    }

    expect(findByCalls).toHaveLength(0);
  });

  test("each call gets its own empty value, so no batch can change another's", async () => {
    const project: ObjectID = ObjectID.generate();

    for (const loader of LOADERS) {
      expect(await loader.load(project)).not.toBe(await loader.load(project));
    }
  });
});

describe("a project with some kinds of configuration", () => {
  test("only the kinds it has are read, each with its own query", async () => {
    const project: ObjectID = ObjectID.generate();
    const other: ObjectID = ObjectID.generate();
    configure(LogScrubRule, project);
    configure(TracePipeline, project, other);

    for (const loader of LOADERS) {
      await loader.load(project);
    }

    expect(queriesOf(LogScrubRule)).toBe(1);
    expect(queriesOf(TracePipeline)).toBe(1);
    expect(queriesOf(TracePipelineProcessor)).toBe(1);
    expect(findByCalls).toHaveLength(3);

    expect(
      ((await LogScrubRuleService.loadScrubRules(project)) as Array<unknown>)
        .length,
    ).toBe(1);
    expect(await LogDropFilterService.loadDropFilters(project)).toEqual([]);
    expect(findByCalls).toHaveLength(3);
  });

  test("a project id is matched whatever its case", async () => {
    const project: ObjectID = ObjectID.generate();
    configured.set(LogScrubRule, [project.toString().toUpperCase()]);

    await LogScrubRuleService.loadScrubRules(
      new ObjectID(project.toString().toLowerCase()),
    );

    expect(queriesOf(LogScrubRule)).toBe(0);

    ConfiguredProjects.clearAll();
    configured.set(LogScrubRule, [project.toString().toLowerCase()]);
    await LogScrubRuleService.loadScrubRules(
      new ObjectID(project.toString().toUpperCase()),
    );

    expect(queriesOf(LogScrubRule)).toBe(1);
  });
});

describe("100 batches of one project at once", () => {
  test("make one query a loader, and again only once when its minute is over", async () => {
    const project: ObjectID = ObjectID.generate();

    for (const loader of LOADERS) {
      configure(loader.modelType, project);
    }

    findByDelayMs = 5;

    const loadAll: () => Promise<void> = async (): Promise<void> => {
      await Promise.all(
        Array.from({ length: 100 }, () => {
          return Promise.all(
            LOADERS.map((loader: Loader): Promise<unknown> => {
              return loader.load(project);
            }),
          );
        }),
      );
    };

    await loadAll();

    for (const loader of LOADERS) {
      for (const queried of loader.queried) {
        expect(queriesOf(queried)).toBe(1);
      }

      expect(readsOf(loader.modelType)).toBe(1);
    }

    // Every batch was handed the same rows, loaded once.
    for (const loader of LOADERS) {
      const loaded: unknown = await loader.load(project);
      expect(loader.isNone(loaded)).toBe(false);
      expect(await loader.load(project)).toBe(loaded);
    }

    // Past the set's time and the few seconds it may be used while read again.
    now =
      T0 + CONFIGURED_PROJECTS_TTL_MS + CONFIGURED_PROJECTS_MAX_STALE_MS + 1;
    await loadAll();

    for (const loader of LOADERS) {
      for (const queried of loader.queried) {
        expect(queriesOf(queried)).toBe(2);
      }

      expect(readsOf(loader.modelType)).toBe(2);
    }
  });
});

describe("a configuration saved, or removed", () => {
  test("a drop filter saved is read within a minute", async () => {
    const project: ObjectID = ObjectID.generate();

    expect(await LogDropFilterService.loadDropFilters(project)).toEqual([]);

    // The filter is saved: the next read of which projects have one finds it.
    configure(LogDropFilter, project);

    now = T0 + CONFIGURED_PROJECTS_TTL_MS - 1;
    expect(await LogDropFilterService.loadDropFilters(project)).toEqual([]);
    expect(readsOf(LogDropFilter)).toBe(1);

    // A busy server: the batch past the set's time starts the read, the next has it.
    now = T0 + CONFIGURED_PROJECTS_TTL_MS;
    await LogDropFilterService.loadDropFilters(project);
    await new Promise<void>((resolve: () => void) => {
      setImmediate(resolve);
    });
    expect(readsOf(LogDropFilter)).toBe(2);
    expect(await LogDropFilterService.loadDropFilters(project)).toHaveLength(1);
  });

  test("on a server that was idle past that, the first batch waits for the read and has it", async () => {
    const project: ObjectID = ObjectID.generate();

    expect(await LogScrubRuleService.loadScrubRules(project)).toEqual([]);
    configure(LogScrubRule, project);

    // Never more than a minute: what a project's own configuration was kept.
    expect(
      CONFIGURED_PROJECTS_TTL_MS + CONFIGURED_PROJECTS_MAX_STALE_MS,
    ).toBeLessThanOrEqual(PROJECT_CONFIG_TTL_MS);

    now = T0 + CONFIGURED_PROJECTS_TTL_MS + CONFIGURED_PROJECTS_MAX_STALE_MS;
    expect(await LogScrubRuleService.loadScrubRules(project)).toEqual([]);

    now =
      T0 + CONFIGURED_PROJECTS_TTL_MS + CONFIGURED_PROJECTS_MAX_STALE_MS + 1;
    expect(await LogScrubRuleService.loadScrubRules(project)).toHaveLength(1);
  });

  test("a project's last scrub rule removed: its batches get none, with no query, once the set is read again", async () => {
    const project: ObjectID = ObjectID.generate();
    configure(LogScrubRule, project);

    expect(await LogScrubRuleService.loadScrubRules(project)).toHaveLength(1);

    configure(LogScrubRule);
    now =
      T0 + CONFIGURED_PROJECTS_TTL_MS + CONFIGURED_PROJECTS_MAX_STALE_MS + 1;

    expect(await LogScrubRuleService.loadScrubRules(project)).toEqual([]);
    expect(queriesOf(LogScrubRule)).toBe(1);
  });

  test("MetricPipelineRuleService.clearCache() forgets which projects have rules too", async () => {
    const project: ObjectID = ObjectID.generate();

    expect(
      (await MetricPipelineRuleService.loadRules(project)).projectRules,
    ).toEqual([]);
    expect(readsOf(MetricPipelineRule)).toBe(1);

    configure(MetricPipelineRule, project);
    MetricPipelineRuleService.clearCache();

    expect(
      (await MetricPipelineRuleService.loadRules(project)).projectRules,
    ).toHaveLength(1);
    expect(readsOf(MetricPipelineRule)).toBe(2);
    expect(queriesOf(MetricPipelineRule)).toBe(1);
  });

  test("a project still configured is read again once its own minute is over, as before", async () => {
    const project: ObjectID = ObjectID.generate();
    configure(LogScrubRule, project);
    await LogScrubRuleService.loadScrubRules(project);

    now = T0 + PROJECT_CONFIG_TTL_MS - 1;
    await LogScrubRuleService.loadScrubRules(project);
    await settle();
    expect(queriesOf(LogScrubRule)).toBe(1);

    now = T0 + PROJECT_CONFIG_TTL_MS + 1;
    await LogScrubRuleService.loadScrubRules(project);
    expect(queriesOf(LogScrubRule)).toBe(2);
  });
});

describe("a set that cannot be read", () => {
  test("is never taken for none: while none was ever read, each project is read on its own", async () => {
    setReadFails = true;
    const project: ObjectID = ObjectID.generate();
    const warn: SpyInstance<typeof logger.warn> = jest
      .spyOn(logger, "warn")
      .mockImplementation((): void => {});

    for (const loader of LOADERS) {
      expect(loader.isNone(await loader.load(project))).toBe(false);

      for (const queried of loader.queried) {
        expect(queriesOf(queried)).toBe(1);
      }
    }

    // Logged, once a minute at most for every set.
    expect(warn).toHaveBeenCalledTimes(2);
    expect(String(warn.mock.calls[0]![0])).toContain(
      "could not read which projects have",
    );
  });

  test("once read, a failed read keeps what was read last", async () => {
    const configuredProject: ObjectID = ObjectID.generate();
    const unconfigured: ObjectID = ObjectID.generate();
    configure(LogScrubRule, configuredProject);
    jest.spyOn(logger, "warn").mockImplementation((): void => {});

    await LogScrubRuleService.loadScrubRules(configuredProject);

    setReadFails = true;
    now =
      T0 + CONFIGURED_PROJECTS_TTL_MS + CONFIGURED_PROJECTS_MAX_STALE_MS + 1;

    expect(await LogScrubRuleService.loadScrubRules(unconfigured)).toEqual([]);
    expect(
      await LogScrubRuleService.loadScrubRules(configuredProject),
    ).toHaveLength(1);
    expect(readsOf(LogScrubRule)).toBe(2);
    expect(queriesOf(LogScrubRule)).toBe(2);
  });

  test("says whether a project has some only once it was read: null before, then true or false (#12550)", async () => {
    const listed: ObjectID = ObjectID.generate();
    const unlisted: ObjectID = ObjectID.generate();
    const scrubRules: ConfiguredProjects = new ConfiguredProjects({
      modelType: LogScrubRule,
      what: "log scrub rules",
    });
    jest.spyOn(logger, "warn").mockImplementation((): void => {});

    setReadFails = true;
    expect(await scrubRules.has(listed)).toBeNull();
    expect(await scrubRules.mayHave(listed)).toBe(true);
    expect(await scrubRules.mayHave(unlisted)).toBe(true);

    setReadFails = false;
    configure(LogScrubRule, listed);
    now = T0 + CONFIGURED_PROJECTS_TTL_MS;

    expect(await scrubRules.has(listed)).toBe(true);
    expect(await scrubRules.has(listed.toString().toUpperCase())).toBe(true);
    expect(await scrubRules.has(unlisted)).toBe(false);
    expect(await scrubRules.mayHave(unlisted)).toBe(false);

    // A read that fails after keeps what was read last.
    setReadFails = true;
    now += CONFIGURED_PROJECTS_TTL_MS + CONFIGURED_PROJECTS_MAX_STALE_MS + 1;

    expect(await scrubRules.has(listed)).toBe(true);
    expect(await scrubRules.has(unlisted)).toBe(false);
  });

  test("with Postgres not connected, each project is read on its own and nothing is logged", async () => {
    (
      ConfiguredProjects.readProjectIds as unknown as {
        mockRestore: () => void;
      }
    ).mockRestore();
    const warn: SpyInstance<typeof logger.warn> = jest.spyOn(logger, "warn");
    const project: ObjectID = ObjectID.generate();

    expect(await LogScrubRuleService.loadScrubRules(project)).toHaveLength(1);
    expect(queriesOf(LogScrubRule)).toBe(1);
    expect(warn).not.toHaveBeenCalled();
  });
});

describe("a project's configuration that cannot be read again (#12532)", () => {
  const POSTGRES_DOWN: string =
    "Connection terminated due to connection timeout";

  // Postgres fails every read: of a project's rows, and of which projects have a kind.
  function failPostgres(): void {
    rowsOf = (): Array<unknown> => {
      throw new Error(POSTGRES_DOWN);
    };
    setReadFails = true;
  }

  function configureEveryKind(...projects: Array<ObjectID>): void {
    for (const loader of LOADERS) {
      configure(loader.modelType, ...projects);
    }
  }

  test("each kind answers what it read last, and asks Postgres again only a few seconds later", async () => {
    jest.spyOn(logger, "warn").mockImplementation((): void => {});
    const project: ObjectID = ObjectID.generate();
    configureEveryKind(project);

    const read: Array<unknown> = [];

    for (const loader of LOADERS) {
      const loaded: unknown = await loader.load(project);

      expect([loader.kind, loader.isNone(loaded)]).toEqual([
        loader.kind,
        false,
      ]);
      read.push(loaded);
    }

    const queriesWhileUp: number = findByCalls.length;

    failPostgres();
    now = T0 + PROJECT_CONFIG_TTL_MS + 1;

    for (let index: number = 0; index < LOADERS.length; index++) {
      const loader: Loader = LOADERS[index]!;

      // The very value read last: not none, not a copy.
      expect([
        loader.kind,
        (await loader.load(project)) === read[index],
      ]).toEqual([loader.kind, true]);
    }

    // One read again of each kind, each failing at its first query.
    expect(findByCalls.length).toBe(queriesWhileUp + LOADERS.length);

    // Until the retry interval is over, no batch asks Postgres.
    now = T0 + PROJECT_CONFIG_TTL_MS + 1 + FAILED_READ_RETRY_MS;

    for (const loader of LOADERS) {
      await loader.load(project);
    }

    expect(findByCalls.length).toBe(queriesWhileUp + LOADERS.length);

    // Then it is asked again, once a kind: still failing, still the last read.
    now = T0 + PROJECT_CONFIG_TTL_MS + 2 + FAILED_READ_RETRY_MS;

    for (let index: number = 0; index < LOADERS.length; index++) {
      const loader: Loader = LOADERS[index]!;

      expect([
        loader.kind,
        (await loader.load(project)) === read[index],
      ]).toEqual([loader.kind, true]);
    }

    expect(findByCalls.length).toBe(queriesWhileUp + 2 * LOADERS.length);

    // Postgres is back: what it reads is used at once.
    rowsOf = rowsOfEveryKind;
    setReadFails = false;
    now = T0 + PROJECT_CONFIG_TTL_MS + 3 + 2 * FAILED_READ_RETRY_MS;

    for (let index: number = 0; index < LOADERS.length; index++) {
      const loader: Loader = LOADERS[index]!;
      const loaded: unknown = await loader.load(project);

      expect([
        loader.kind,
        loaded === read[index],
        loader.isNone(loaded),
      ]).toEqual([loader.kind, false, false]);
    }
  });

  test("a project never read on this server: a read that fails rejects, as before, and its caller decides", async () => {
    const project: ObjectID = ObjectID.generate();
    configureEveryKind(project);
    rowsOf = (): Array<unknown> => {
      throw new Error(POSTGRES_DOWN);
    };

    for (const loader of LOADERS) {
      await expect(loader.load(project)).rejects.toThrow(POSTGRES_DOWN);
    }

    // Asked again by the next batch: nothing is kept of a read that failed.
    for (const loader of LOADERS) {
      await expect(loader.load(project)).rejects.toThrow(POSTGRES_DOWN);
    }

    expect(findByCalls.length).toBe(2 * LOADERS.length);
  });

  test("a project the set lists, never read on this server: its scrub rules' read that fails rejects as ScrubRulesUnreadableError, so its batch is not stored without them (#12550); every other kind's rejects as before", async () => {
    const project: ObjectID = ObjectID.generate();
    configureEveryKind(project);
    rowsOf = (): Array<unknown> => {
      throw new Error(POSTGRES_DOWN);
    };

    for (const loader of LOADERS) {
      let thrown: unknown = null;

      try {
        await loader.load(project);
      } catch (err) {
        thrown = err;
      }

      const isScrubRules: boolean =
        loader.kind === "log scrub rules" ||
        loader.kind === "trace scrub rules";

      expect([loader.kind, isScrubRulesUnreadable(thrown)]).toEqual([
        loader.kind,
        isScrubRules,
      ]);
      expect((thrown as Error).message).toContain(POSTGRES_DOWN);

      if (isScrubRules) {
        expect((thrown as ScrubRulesUnreadableError).what).toBe(loader.kind);
        expect((thrown as ScrubRulesUnreadableError).projectId).toBe(
          project.toString(),
        );
      }
    }
  });

  test("the set never read either: a scrub rules' read that fails rejects with its own error - not known to have any, the batch goes without them", async () => {
    const project: ObjectID = ObjectID.generate();
    jest.spyOn(logger, "warn").mockImplementation((): void => {});
    failPostgres();

    for (const service of [LogScrubRuleService, TraceScrubRuleService]) {
      let thrown: unknown = null;

      try {
        await service.loadScrubRules(project);
      } catch (err) {
        thrown = err;
      }

      expect(isScrubRulesUnreadable(thrown)).toBe(false);
      expect((thrown as Error).message).toBe(POSTGRES_DOWN);
    }
  });

  test("a project that has none of a kind any more lets what it read go: once it has some again, a read that fails rejects, never answering what it had", async () => {
    const project: ObjectID = ObjectID.generate();
    configure(LogScrubRule, project);

    expect(await LogScrubRuleService.loadScrubRules(project)).toHaveLength(1);

    // Its rules removed: none, once the set is read again.
    configure(LogScrubRule);
    now =
      T0 + CONFIGURED_PROJECTS_TTL_MS + CONFIGURED_PROJECTS_MAX_STALE_MS + 1;

    expect(await LogScrubRuleService.loadScrubRules(project)).toEqual([]);

    // A rule added again, and the read of the project's rules fails.
    configure(LogScrubRule, project);
    now += CONFIGURED_PROJECTS_TTL_MS + CONFIGURED_PROJECTS_MAX_STALE_MS + 1;
    rowsOf = (): Array<unknown> => {
      throw new Error(POSTGRES_DOWN);
    };

    await expect(LogScrubRuleService.loadScrubRules(project)).rejects.toThrow(
      POSTGRES_DOWN,
    );
  });

  test("a read that fails is logged once a minute for each kind, not for each batch or project", async () => {
    const warn: SpyInstance<typeof logger.warn> = jest
      .spyOn(logger, "warn")
      .mockImplementation((): void => {});
    const projects: Array<ObjectID> = [
      ObjectID.generate(),
      ObjectID.generate(),
    ];
    configure(LogScrubRule, ...projects);
    configure(LogDropFilter, ...projects);

    for (const project of projects) {
      await LogScrubRuleService.loadScrubRules(project);
      await LogDropFilterService.loadDropFilters(project);
    }

    failPostgres();
    now = T0 + PROJECT_CONFIG_TTL_MS + 1;

    for (let batch: number = 0; batch < 3; batch++) {
      for (const project of projects) {
        expect(await LogScrubRuleService.loadScrubRules(project)).toHaveLength(
          1,
        );
        expect(
          await LogDropFilterService.loadDropFilters(project),
        ).toHaveLength(1);
      }

      now += FAILED_READ_RETRY_MS + 1;
    }

    const logged: Array<string> = warn.mock.calls.map(
      (call: Array<unknown>): string => {
        return String(call[0]);
      },
    );

    for (const kind of ["log scrub rules", "log drop filters"]) {
      expect([
        kind,
        logged.filter((message: string): boolean => {
          return message.startsWith(
            `Telemetry ingest: could not read the ${kind} of project `,
          );
        }).length,
      ]).toEqual([kind, 1]);
    }
  });
});

describe("the read of which projects have a kind", () => {
  test("asks Postgres for the distinct projects of its enabled rows, in lower case", async () => {
    (
      ConfiguredProjects.readProjectIds as unknown as {
        mockRestore: () => void;
      }
    ).mockRestore();

    const calls: Array<Array<unknown>> = [];
    const builder: Record<string, (...args: Array<unknown>) => unknown> = {};

    for (const step of ["select", "distinct", "where"]) {
      builder[step] = (...args: Array<unknown>): unknown => {
        calls.push([step, ...args]);
        return builder;
      };
    }

    builder["getRawMany"] = async (): Promise<Array<unknown>> => {
      calls.push(["getRawMany"]);
      return [
        { projectId: "AAAAAAAA-0000-4000-8000-000000000001" },
        { projectId: "bbbbbbbb-0000-4000-8000-000000000002" },
        { projectId: null },
      ];
    };

    const repositories: Array<unknown> = [];
    repositoryOf = (modelType: unknown): unknown => {
      repositories.push(modelType);
      return {
        createQueryBuilder: (alias: string): unknown => {
          calls.push(["createQueryBuilder", alias]);
          return builder;
        },
      };
    };

    const projectIds: Set<string> =
      await ConfiguredProjects.readProjectIds(LogDropFilter);

    expect(repositories).toEqual([LogDropFilter]);
    expect(calls).toEqual([
      ["createQueryBuilder", "row"],
      ["select", "row.projectId", "projectId"],
      ["distinct", true],
      ["where", "row.isEnabled = :isEnabled", { isEnabled: true }],
      ["getRawMany"],
    ]);
    expect(Array.from(projectIds).sort()).toEqual([
      "aaaaaaaa-0000-4000-8000-000000000001",
      "bbbbbbbb-0000-4000-8000-000000000002",
    ]);
  });
});

describe("a project's pipelines and their processors", () => {
  type Processor = {
    _id: string;
    name: string;
    processorType: string;
    configuration: JSONObject;
    sortOrder: number;
    [foreignKey: string]: unknown;
  };

  function processor(
    foreignKey: string,
    pipelineId: string,
    name: string,
    sortOrder: number,
  ): Processor {
    return {
      _id: `${pipelineId}-${name}`,
      name: name,
      processorType: LogPipelineProcessorType.AttributeRemapper,
      configuration: {},
      sortOrder: sortOrder,
      [foreignKey]: pipelineId,
    };
  }

  const SIGNALS: Array<{
    signal: string;
    pipelineModel: unknown;
    processorModel: unknown;
    foreignKey: string;
    load: (
      projectId: ObjectID,
    ) => Promise<Array<LoadedPipeline | LoadedTracePipeline>>;
  }> = [
    {
      signal: "logs",
      pipelineModel: LogPipeline,
      processorModel: LogPipelineProcessor,
      foreignKey: "logPipelineId",
      load: (
        projectId: ObjectID,
      ): Promise<Array<LoadedPipeline | LoadedTracePipeline>> => {
        return LogPipelineService.loadPipelines(projectId);
      },
    },
    {
      signal: "traces",
      pipelineModel: TracePipeline,
      processorModel: TracePipelineProcessor,
      foreignKey: "tracePipelineId",
      load: (
        projectId: ObjectID,
      ): Promise<Array<LoadedPipeline | LoadedTracePipeline>> => {
        return TracePipelineService.loadPipelines(projectId);
      },
    },
  ];

  describe.each(SIGNALS)("$signal", (signal: (typeof SIGNALS)[number]) => {
    test("are read with one query for all of them, each pipeline given its own, in order", async () => {
      const project: ObjectID = ObjectID.generate();
      configured.set(signal.pipelineModel, [project.toString()]);
      const pipelines: Array<JSONObject> = ["first", "second", "third"].map(
        (name: string, index: number): JSONObject => {
          return {
            _id: `${name}-pipeline`,
            name: name,
            filterQuery: "",
            sortOrder: index + 1,
          };
        },
      );

      rowsOf = (modelType: unknown): Array<unknown> => {
        if (modelType === signal.pipelineModel) {
          return pipelines;
        }

        // As the database sorts them: by sortOrder, the pipelines' mixed.
        return [
          processor(signal.foreignKey, "third-pipeline", "t1", 1),
          processor(signal.foreignKey, "first-pipeline", "f1", 1),
          processor(signal.foreignKey, "first-pipeline", "f2", 2),
          processor(signal.foreignKey, "third-pipeline", "t2", 5),
          processor(signal.foreignKey, "first-pipeline", "f3", 9),
        ];
      };

      const loaded: Array<LoadedPipeline | LoadedTracePipeline> =
        await signal.load(project);

      expect(findByCalls).toHaveLength(2);
      expect(findByCalls[1]!.modelType).toBe(signal.processorModel);
      const { query, ...rest } = findByCalls[1]!.args;
      expect(inValues(query[signal.foreignKey])).toEqual([
        "first-pipeline",
        "second-pipeline",
        "third-pipeline",
      ]);
      expect(query["isEnabled"]).toBe(true);
      expect(Object.keys(query).sort()).toEqual(
        [signal.foreignKey, "isEnabled"].sort(),
      );
      expect(rest).toEqual({
        skip: 0,
        limit: LIMIT_MAX,
        sort: { sortOrder: SortOrder.Ascending },
        select: {
          _id: true,
          name: true,
          processorType: true,
          configuration: true,
          sortOrder: true,
          [signal.foreignKey]: true,
        },
        props: { isRoot: true },
      });

      expect(
        loaded.map((item: LoadedPipeline | LoadedTracePipeline) => {
          return [
            item.pipeline.name,
            item.processors.map((one: { name?: string | undefined }) => {
              return one.name;
            }),
          ];
        }),
      ).toEqual([
        ["first", ["f1", "f2", "f3"]],
        ["second", []],
        ["third", ["t1", "t2"]],
      ]);
    });

    test("a project with no enabled pipeline asks for no processors", async () => {
      const project: ObjectID = ObjectID.generate();
      configured.set(signal.pipelineModel, [project.toString()]);
      rowsOf = (): Array<unknown> => {
        return [];
      };

      expect(await signal.load(project)).toEqual([]);
      expect(findByCalls).toHaveLength(1);
    });

    test("should one query ever return as many as it may, each pipeline's are read on its own, as before", async () => {
      const project: ObjectID = ObjectID.generate();
      configured.set(signal.pipelineModel, [project.toString()]);

      rowsOf = (modelType: unknown, args: FindByArgs): Array<unknown> => {
        if (modelType === signal.pipelineModel) {
          return [
            { _id: "a-pipeline", name: "a", filterQuery: "", sortOrder: 1 },
            { _id: "b-pipeline", name: "b", filterQuery: "", sortOrder: 2 },
          ];
        }

        const pipelineId: unknown = args.query[signal.foreignKey];

        if (typeof pipelineId === "string") {
          return [processor(signal.foreignKey, pipelineId, "own", 1)];
        }

        return Array.from(
          { length: LIMIT_MAX },
          (_: unknown, index: number) => {
            return processor(
              signal.foreignKey,
              "a-pipeline",
              `p${index}`,
              index,
            );
          },
        );
      };

      const loaded: Array<LoadedPipeline | LoadedTracePipeline> =
        await signal.load(project);

      expect(findByCalls).toHaveLength(4);
      expect(findByCalls[2]!.args.query).toEqual({
        [signal.foreignKey]: "a-pipeline",
        isEnabled: true,
      });
      expect(findByCalls[3]!.args.query).toEqual({
        [signal.foreignKey]: "b-pipeline",
        isEnabled: true,
      });
      expect(
        loaded.map((item: LoadedPipeline | LoadedTracePipeline) => {
          return item.processors.length;
        }),
      ).toEqual([1, 1]);
    });
  });
});
