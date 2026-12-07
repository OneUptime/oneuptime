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

jest.mock("Common/Server/Infrastructure/Queue", () => {
  return {
    __esModule: true,
    default: { addJob: jest.fn() },
    QueueName: {
      Workflow: "Workflow",
      Worker: "Worker",
      Telemetry: "Telemetry",
      Runbook: "Runbook",
    },
  };
});

import LogScrubRuleService from "../../FeatureSet/Telemetry/Services/LogScrubRuleService";
import MetricPipelineRuleService, {
  MetricRulesForProject,
} from "../../FeatureSet/Telemetry/Services/MetricPipelineRuleService";
import OtelMetricsIngestService from "../../FeatureSet/Telemetry/Services/OtelMetricsIngestService";
import SessionReplayScrubService from "../../FeatureSet/Telemetry/Services/SessionReplayScrubService";
import ConfiguredProjects from "../../FeatureSet/Telemetry/Utils/ConfiguredProjects";
import PipelineCache, {
  FAILED_READ_LOG_INTERVAL_MS,
  FAILED_READ_RETRY_MS,
} from "../../FeatureSet/Telemetry/Utils/PipelineCache";
import { forgetLoggedProjectConfigFailures } from "../../FeatureSet/Telemetry/Utils/ProjectConfigLoad";
import MetricPipelineRule from "Common/Models/DatabaseModels/MetricPipelineRule";
import { TelemetryRequest } from "Common/Server/Middleware/TelemetryIngest";
import OTelIngestService, {
  TelemetryServiceMetadata,
} from "Common/Server/Services/OpenTelemetryIngestService";
import logger from "Common/Server/Utils/Logger";
import SyslogDeviceMatcher from "Common/Server/Utils/Syslog/SyslogDeviceMatcher";
import TelemetryUtil from "Common/Server/Utils/Telemetry/Telemetry";
import { JSONObject } from "Common/Types/JSON";
import MetricPipelineRuleType from "Common/Types/Metrics/MetricPipelineRuleType";
import ObjectID from "Common/Types/ObjectID";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  Loader,
  Loaders,
  PROJECT_ID,
  SECRET,
  SERVICE_METADATA,
  SURFACES,
  Surface,
  logDropFilter,
  logKeysRule,
  resetStoredRows,
  storedRows,
  traceDropFilter,
} from "./ProjectConfigSurfacesHarness";

/*
 * ---------------------------------------------------------------------------
 * A PROJECT'S CONFIGURATION THAT CANNOT BE READ AGAIN KEEPS WHAT WAS READ
 * LAST (#12532).
 *
 * Each loader keeps a project's pipelines, drop filters, scrub rules,
 * metric pipeline rules and LLM model prices a minute on a server, then
 * reads them again. A read again that failed - a Postgres timeout, a pool
 * used up under load, a failover - left the batch without them: stored
 * with the secrets its scrub rules hide, its drop filters not dropping,
 * its pipelines not run, until a read succeeded. Pinned, for every
 * surface that ingests logs or traces, with each loader's read of the
 * project's rows failing from a minute on:
 *
 *   - the batch is scrubbed, and filtered, by what was read last;
 *   - Postgres is asked again FAILED_READ_RETRY_MS later, not by every
 *     batch, and what it answers once it can is used at once;
 *   - the failure is logged once a minute for each kind, not each batch;
 *   - a project never read on this server, while which projects have
 *     each kind was never read either, goes without, as before. One known
 *     to have scrub rules is held back instead, and tried again (#12550,
 *     ScrubRulesNeverReadHeldBack.test.ts).
 *
 * And for an OTLP metrics batch's pipeline rules, and a session replay
 * chunk's scrub rules - never read, its load still throws, and the chunk
 * is not stored.
 *
 * Only the persistence edges are replaced - each loader's read of the
 * project's rows, and of which projects have its kind: its gate
 * (ConfiguredProjects), its cache (PipelineCache) and the surfaces run.
 * ---------------------------------------------------------------------------
 */

// The clock: real time, moved on by the test.
const realNow: () => number = Date.now.bind(Date);
let clockOffsetMs: number;

function moveClock(ms: number): void {
  clockOffsetMs += ms;
}

// Postgres: up, or every read fails.
let isPostgresDown: boolean;
const POSTGRES_DOWN: string = "Connection terminated due to connection timeout";

// Each loader's reads of the project's rows, by what it loads.
let readsOfKind: Map<string, number>;

function readsOf(what: string): number {
  return readsOfKind.get(what) ?? 0;
}

// A loader's read of the project's rows: counted, and failing while Postgres is down.
function readOf(
  loader: Loader,
  rows: () => Record<string, unknown>,
): () => Promise<unknown> {
  return async (): Promise<unknown> => {
    readsOfKind.set(loader.what, readsOf(loader.what) + 1);

    if (isPostgresDown) {
      throw new Error(POSTGRES_DOWN);
    }

    const answers: Record<string, unknown> = rows();

    return loader.what in answers ? answers[loader.what] : [];
  };
}

/*
 * Each loader of the surface reads what the test gives for its kind (none
 * otherwise) while Postgres is up, and fails while it is down.
 */
function stubReads(
  loaders: Array<Loader>,
  rows: () => Record<string, unknown>,
): void {
  for (const loader of loaders) {
    jest
      .spyOn(loader.service, loader.fromDatabase)
      .mockImplementation(readOf(loader, rows));
  }
}

let loggedWarnings: Array<string>;
let loggedErrors: Array<string>;

// What the caches logged of reads that failed, for one kind.
function failedReadLogs(what: string): Array<string> {
  return loggedWarnings.filter((message: string): boolean => {
    return message.startsWith(
      `Telemetry ingest: could not read the ${what} of project ${PROJECT_ID.toString()};`,
    );
  });
}

// A drop filter of the surface's kind that drops "keep me".
function dropKeepMe(surface: Surface): unknown {
  return surface.dropFilters === "trace drop filters"
    ? traceDropFilter("name = 'keep me'")
    : logDropFilter("body = 'keep me'");
}

function expectSecretStoredAsSent(): void {
  expect(storedRows.length).toBeGreaterThan(0);
  expect(JSON.stringify(storedRows)).toContain(SECRET);
}

beforeEach(() => {
  clockOffsetMs = 0;
  isPostgresDown = false;
  readsOfKind = new Map<string, number>();
  loggedWarnings = [];
  loggedErrors = [];
  resetStoredRows();

  // Every loader on this server starts with nothing read.
  PipelineCache.clearAll();
  ConfiguredProjects.clearAll();
  forgetLoggedProjectConfigFailures();

  jest.spyOn(Date, "now").mockImplementation((): number => {
    return realNow() + clockOffsetMs;
  });

  // The project has every kind: each set lists it, and fails while Postgres does.
  jest
    .spyOn(ConfiguredProjects, "readProjectIds")
    .mockImplementation(async (): Promise<Set<string>> => {
      if (isPostgresDown) {
        throw new Error(POSTGRES_DOWN);
      }

      return new Set<string>([PROJECT_ID.toString().toLowerCase()]);
    });

  // The service a Fluentd or syslog batch names (OTLP resolves its own).
  jest
    .spyOn(OTelIngestService, "telemetryServiceFromName")
    .mockResolvedValue(
      SERVICE_METADATA as unknown as TelemetryServiceMetadata as never,
    );

  jest.spyOn(logger, "warn").mockImplementation(((message: unknown): void => {
    loggedWarnings.push(
      message instanceof Error ? message.message : String(message),
    );
  }) as never);
  jest.spyOn(logger, "error").mockImplementation(((message: unknown): void => {
    loggedErrors.push(
      message instanceof Error ? message.message : String(message),
    );
  }) as never);
});

afterEach(() => {
  jest.restoreAllMocks();
  SyslogDeviceMatcher.clearCaches();
  PipelineCache.clearAll();
  ConfiguredProjects.clearAll();
});

describe.each(
  SURFACES.map((surface: Surface): [string, Surface] => {
    return [surface.name, surface];
  }),
)("%s", (_name: string, surface: Surface) => {
  // The project's scrub rules hide the secret; its drop filters drop "drop me".
  function readsTheProjectsRules(): void {
    stubReads(surface.loaders, (): Record<string, unknown> => {
      return {
        [surface.scrubRules]: surface.keysRule(),
        [surface.dropFilters]: surface.dropFirst(),
      };
    });
  }

  async function expectSecretHiddenAndDropped(): Promise<void> {
    resetStoredRows();
    await surface.ingestSecret();
    surface.expectSecretHidden();

    resetStoredRows();
    await surface.ingestTwo();
    expect(surface.storedNames()).toEqual(["keep me"]);
  }

  test("read again a minute on while Postgres fails: the secret is still hidden and the drop filter still drops, by what was read last", async () => {
    surface.setup();
    readsTheProjectsRules();

    await expectSecretHiddenAndDropped();

    moveClock(61_000);
    isPostgresDown = true;

    await expectSecretHiddenAndDropped();

    // Each kind was read again, failed, and is used as it was read last.
    for (const loader of surface.loaders) {
      expect([loader.what, readsOf(loader.what)]).toEqual([loader.what, 2]);
    }

    // No batch went without its configuration.
    expect(
      loggedErrors.filter((message: string): boolean => {
        return message.includes("this batch is ingested without them");
      }),
    ).toEqual([]);
  });

  test("Postgres is asked again a few seconds on, not by every batch, and what it answers once it can is used at once", async () => {
    surface.setup();

    // By the time Postgres is back, the drop filter drops "keep me" instead.
    let dropsKeepMe: boolean = false;

    stubReads(surface.loaders, (): Record<string, unknown> => {
      return {
        [surface.scrubRules]: surface.keysRule(),
        [surface.dropFilters]: dropsKeepMe
          ? dropKeepMe(surface)
          : surface.dropFirst(),
      };
    });

    await expectSecretHiddenAndDropped();

    moveClock(61_000);
    isPostgresDown = true;

    // Three batches within the retry interval: one read again of each kind.
    await expectSecretHiddenAndDropped();
    resetStoredRows();
    await surface.ingestSecret();
    surface.expectSecretHidden();

    for (const loader of surface.loaders) {
      expect([loader.what, readsOf(loader.what)]).toEqual([loader.what, 2]);
    }

    // Past it, read again, still failing: still what was read last.
    moveClock(FAILED_READ_RETRY_MS + 1);
    await expectSecretHiddenAndDropped();

    for (const loader of surface.loaders) {
      expect([loader.what, readsOf(loader.what)]).toEqual([loader.what, 3]);
    }

    // Postgres is back: the next batch has what it reads, kept a minute.
    isPostgresDown = false;
    dropsKeepMe = true;
    moveClock(FAILED_READ_RETRY_MS + 1);

    for (let batch: number = 0; batch < 2; batch++) {
      resetStoredRows();
      await surface.ingestTwo();
      expect(surface.storedNames()).toEqual(["drop me"]);

      for (const loader of surface.loaders) {
        expect([loader.what, readsOf(loader.what)]).toEqual([loader.what, 4]);
      }

      moveClock(30_000);
    }
  });

  test("a failure is logged once a minute for each kind, with how many failed since, not for each batch", async () => {
    surface.setup();
    readsTheProjectsRules();

    await surface.ingestSecret();

    moveClock(61_000);
    isPostgresDown = true;

    for (let batch: number = 0; batch < 3; batch++) {
      moveClock(FAILED_READ_RETRY_MS + 1);
      resetStoredRows();
      await surface.ingestSecret();
      surface.expectSecretHidden();
    }

    for (const loader of surface.loaders) {
      const logs: Array<string> = failedReadLogs(loader.what);

      expect([loader.what, logs.length]).toEqual([loader.what, 1]);
      expect(logs[0]).toContain(
        `; the ${loader.what} it read ${Math.round((61_000 + FAILED_READ_RETRY_MS + 1) / 1000)} s ago are used until they can be read, tried again every ${FAILED_READ_RETRY_MS / 1000} s`,
      );
      expect(logs[0]).not.toContain("since the last report");
    }

    // A minute on, logged again: with the two failures not logged since.
    moveClock(FAILED_READ_LOG_INTERVAL_MS);
    resetStoredRows();
    await surface.ingestSecret();
    surface.expectSecretHidden();

    for (const loader of surface.loaders) {
      const logs: Array<string> = failedReadLogs(loader.what);

      expect([loader.what, logs.length]).toEqual([loader.what, 2]);
      expect(logs[1]).toContain("(2 more failed since the last report)");
    }

    // The error behind it is logged with it.
    expect(loggedWarnings).toContain(POSTGRES_DOWN);
  });

  test("a project never read on this server, its read failing, and which projects have each kind never read either: goes without its configuration, as before - stored, and logged once a minute", async () => {
    surface.setup();
    readsTheProjectsRules();
    isPostgresDown = true;

    await surface.ingestSecret();

    /*
     * Nothing to fall back on, and not known to have any: stored as sent.
     * A project known to have scrub rules is held back instead (#12550).
     */
    expectSecretStoredAsSent();

    resetStoredRows();
    await surface.ingestSecret();
    expectSecretStoredAsSent();

    for (const loader of surface.loaders) {
      expect([
        loader.what,
        loggedErrors.filter((message: string): boolean => {
          return message.startsWith(
            `${surface.name}: could not load the ${loader.what} of project ${PROJECT_ID.toString()}; this batch is ingested without them`,
          );
        }).length,
      ]).toEqual([loader.what, 1]);
    }

    // Once it can be read, the batch has it.
    isPostgresDown = false;
    moveClock(FAILED_READ_RETRY_MS + 1);
    await expectSecretHiddenAndDropped();
  });
});

describe("a session replay chunk's scrub rules", () => {
  const RUM_APPLICATION_ID: ObjectID = ObjectID.generate();

  const LOG_SCRUB_RULES: Array<Loader> = [
    {
      what: "log scrub rules",
      service: LogScrubRuleService as unknown as Loaders,
      method: "loadScrubRules",
      fromDatabase: "loadScrubRulesFromDatabase",
    },
  ];

  test("read again while Postgres fails: what was read last", async () => {
    const rules: unknown = logKeysRule();

    stubReads(LOG_SCRUB_RULES, (): Record<string, unknown> => {
      return { "log scrub rules": rules };
    });

    const read: Array<unknown> = await SessionReplayScrubService.loadRules(
      PROJECT_ID,
      RUM_APPLICATION_ID,
    );

    expect(read).toHaveLength(1);

    moveClock(61_000);
    isPostgresDown = true;

    expect(
      await SessionReplayScrubService.loadRules(PROJECT_ID, RUM_APPLICATION_ID),
    ).toEqual(read);
    expect(readsOf("log scrub rules")).toBe(2);
  });

  test("never read on this server, its read failing: the load throws, so the chunk is not stored", async () => {
    stubReads(LOG_SCRUB_RULES, (): Record<string, unknown> => {
      return { "log scrub rules": logKeysRule() };
    });
    isPostgresDown = true;

    await expect(
      SessionReplayScrubService.loadRules(PROJECT_ID, RUM_APPLICATION_ID),
    ).rejects.toThrow(POSTGRES_DOWN);
  });
});

describe("an OTLP metrics batch's pipeline rules", () => {
  const METRIC_RULES: Array<Loader> = [
    {
      what: "metric pipeline rules",
      service: MetricPipelineRuleService as unknown as Loaders,
      method: "loadRules",
      fromDatabase: "loadRulesFromDatabase",
    },
  ];

  const AUTO_DISCOVERY_METHODS: Array<string> = [
    "autoDiscoverKubernetesCluster",
    "autoDiscoverDockerHost",
    "autoDiscoverPodmanHost",
    "autoDiscoverProxmoxCluster",
    "autoDiscoverVMwareVCenter",
    "autoDiscoverCephCluster",
    "autoDiscoverStorageArray",
    "autoDiscoverDockerSwarmCluster",
    "autoDiscoverHost",
    "autoDiscoverServerless",
    "autoDiscoverCloudResource",
    "autoDiscoverRum",
    "autoDiscoverDatabaseServer",
    "autoDiscoverIoTFleet",
  ];

  // The project's one rule: a Drop rule with no filters drops every point.
  function dropEverything(): MetricRulesForProject {
    const rule: MetricPipelineRule = new MetricPipelineRule();
    rule.ruleType = MetricPipelineRuleType.Drop;
    rule.filters = [];

    return { projectRules: [rule], rulesByServiceId: new Map() };
  }

  // The points each batch hands storage.
  let storedPoints: Array<JSONObject>;

  function setupMetrics(): void {
    storedPoints = [];

    const service: Record<string, () => Promise<unknown>> =
      OtelMetricsIngestService as unknown as Record<
        string,
        () => Promise<unknown>
      >;

    jest.spyOn(service, "runBatchHostEnrichment").mockResolvedValue(undefined);
    jest.spyOn(service, "submitMetricsBuffer").mockImplementation((async (
      metrics: Array<JSONObject>,
    ): Promise<void> => {
      storedPoints.push(...metrics.splice(0, metrics.length));
    }) as never);

    for (const method of AUTO_DISCOVERY_METHODS) {
      jest.spyOn(service, method).mockResolvedValue(null);
    }

    jest
      .spyOn(service, "resolveTelemetryResource")
      .mockResolvedValue(SERVICE_METADATA);
    jest
      .spyOn(TelemetryUtil, "indexMetricNameServiceNameMap")
      .mockResolvedValue(undefined as never);
  }

  function metricsRequest(): TelemetryRequest {
    return {
      projectId: PROJECT_ID,
      body: {
        resourceMetrics: [
          {
            resource: {
              attributes: [
                { key: "service.name", value: { stringValue: "checkout" } },
              ],
            },
            scopeMetrics: [
              {
                metrics: [
                  {
                    name: "http.server.active_requests",
                    unit: "1",
                    gauge: {
                      dataPoints: [
                        {
                          asInt: 7,
                          timeUnixNano: `${realNow()}000000`,
                          attributes: [],
                        },
                      ],
                    },
                  },
                ],
              },
            ],
          },
        ],
      },
      headers: {},
    } as unknown as TelemetryRequest;
  }

  async function ingestOnePoint(): Promise<void> {
    storedPoints = [];
    await OtelMetricsIngestService.processMetricsFromQueue(metricsRequest());
  }

  test("read again while Postgres fails: the drop rule read last still drops", async () => {
    setupMetrics();
    stubReads(METRIC_RULES, (): Record<string, unknown> => {
      return { "metric pipeline rules": dropEverything() };
    });

    await ingestOnePoint();
    expect(storedPoints).toEqual([]);

    moveClock(61_000);
    isPostgresDown = true;

    await ingestOnePoint();
    expect(storedPoints).toEqual([]);
    expect(readsOf("metric pipeline rules")).toBe(2);
    expect(failedReadLogs("metric pipeline rules")).toHaveLength(1);
  });

  test("never read on this server, its read failing: the batch is stored without them, as before, and logged once a minute", async () => {
    setupMetrics();
    stubReads(METRIC_RULES, (): Record<string, unknown> => {
      return { "metric pipeline rules": dropEverything() };
    });
    isPostgresDown = true;

    await ingestOnePoint();
    expect(storedPoints).toHaveLength(1);

    await ingestOnePoint();
    expect(storedPoints).toHaveLength(1);

    expect(
      loggedErrors.filter((message: string): boolean => {
        return message.startsWith(
          `OTLP metrics: could not load the metric pipeline rules of project ${PROJECT_ID.toString()}; this batch is ingested without them`,
        );
      }),
    ).toHaveLength(1);
  });
});
