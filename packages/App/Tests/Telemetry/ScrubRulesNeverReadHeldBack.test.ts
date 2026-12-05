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
import ProbeSyslogIngestService from "../../FeatureSet/Telemetry/Services/ProbeSyslogIngestService";
import SessionReplayScrubService from "../../FeatureSet/Telemetry/Services/SessionReplayScrubService";
import ConfiguredProjects from "../../FeatureSet/Telemetry/Utils/ConfiguredProjects";
import PipelineCache from "../../FeatureSet/Telemetry/Utils/PipelineCache";
import {
  FAILED_LOAD_LOG_INTERVAL_MS,
  forgetLoggedProjectConfigFailures,
} from "../../FeatureSet/Telemetry/Utils/ProjectConfigLoad";
import {
  ScrubRulesUnreadableError,
  isScrubRulesUnreadable,
} from "../../FeatureSet/Telemetry/Utils/ScrubRulesUnreadable";
import LogService from "Common/Server/Services/LogService";
import OTelIngestService, {
  TelemetryServiceMetadata,
} from "Common/Server/Services/OpenTelemetryIngestService";
import logger from "Common/Server/Utils/Logger";
import SyslogDeviceMatcher from "Common/Server/Utils/Syslog/SyslogDeviceMatcher";
import TelemetryIngestionBudget from "Common/Server/Utils/Telemetry/TelemetryIngestionBudget";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import {
  Loader,
  Loaders,
  PROJECT_ID,
  SECRET,
  SERVICE_METADATA,
  SURFACES,
  Surface,
  logKeysRule,
  resetStoredRows,
  storedRows,
} from "./ProjectConfigSurfacesHarness";

/*
 * ---------------------------------------------------------------------------
 * A BATCH IS NOT STORED WITHOUT THE SCRUB RULES ITS PROJECT HAS (#12550).
 *
 * A project whose scrub rules this server never read had nothing to fall
 * back on when their first read failed - a Postgres timeout, a pool used
 * up under load, a failover - and its batch was stored without them: the
 * secrets it asked to hide reached ClickHouse. Pinned, for every surface
 * that ingests logs or traces, with the project's rows unreadable while
 * which projects have scrub rules (ConfiguredProjects, #12281) can be read
 * - or was read before the outage:
 *
 *   - the batch is not stored: its processing throws
 *     ScrubRulesUnreadableError, so a queued batch fails its attempt and
 *     is tried again, and a probe's is answered 503 (that is
 *     ScrubRulesUnreadableRetried.test.ts and
 *     ProbeSyslogAndFlowAnswerAfterWrite.test.ts);
 *   - the next try, once the rules can be read, stores it scrubbed;
 *   - it is logged once a minute for each surface, with how many batches
 *     were held back since, never as "ingested without them";
 *   - a project whose set was never read - Postgres down since the server
 *     started - goes without, as before; so do drop filters and pipelines;
 *     one read before uses what was read last (#12532); one the set says
 *     has none is not read at all.
 *
 * Only the persistence edges are replaced: each loader's read of the
 * project's rows, which projects have each kind, and the surfaces' storage.
 * ---------------------------------------------------------------------------
 */

const POSTGRES_DOWN: string = "Connection terminated due to connection timeout";

// The clock: real time, moved on by the test.
const realNow: () => number = Date.now.bind(Date);
let clockOffsetMs: number;

function moveClock(ms: number): void {
  clockOffsetMs += ms;
}

// Whether which projects have each kind can be read, and what it lists.
let isSetReadable: boolean;
let listedProjectIds: Set<string>;

// The kinds whose rows cannot be read: the rest are read.
let unreadable: Set<string>;

let readsOfKind: Map<string, number>;

function readsOf(what: string): number {
  return readsOfKind.get(what) ?? 0;
}

// A loader's read of the project's rows: counted, and failing while its kind is unreadable.
function readOf(
  loader: Loader,
  rows: () => Record<string, unknown>,
): () => Promise<unknown> {
  return async (): Promise<unknown> => {
    readsOfKind.set(loader.what, readsOf(loader.what) + 1);

    if (unreadable.has(loader.what)) {
      throw new Error(POSTGRES_DOWN);
    }

    const answers: Record<string, unknown> = rows();

    return loader.what in answers ? answers[loader.what] : [];
  };
}

/*
 * Each loader of the surface reads what the test gives for its kind (none
 * otherwise), counted, and fails while its kind is unreadable.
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

function heldBackLogs(surface: Surface): Array<string> {
  return loggedWarnings.filter((message: string): boolean => {
    return message.startsWith(
      `${surface.name}: could not read the ${surface.scrubRules} of project ${PROJECT_ID.toString()}, which has some, and this server has never read them; this batch is not stored without them, and is tried again`,
    );
  });
}

function wentWithoutLogs(surface: Surface, what: string): Array<string> {
  return loggedErrors.filter((message: string): boolean => {
    return message.startsWith(
      `${surface.name}: could not load the ${what} of project ${PROJECT_ID.toString()}; this batch is ingested without them`,
    );
  });
}

// What a batch threw, or null when it was processed.
async function thrownBy(work: () => Promise<void>): Promise<unknown> {
  try {
    await work();
    return null;
  } catch (err) {
    return err;
  }
}

function expectHeldBack(thrown: unknown, surface: Surface): void {
  expect(isScrubRulesUnreadable(thrown)).toBe(true);
  expect(thrown).toBeInstanceOf(ScrubRulesUnreadableError);

  const error: ScrubRulesUnreadableError = thrown as ScrubRulesUnreadableError;

  expect(error.what).toBe(surface.scrubRules);
  expect(error.projectId).toBe(PROJECT_ID.toString());
  // The read's own error goes with it, for the log.
  expect(error.message).toContain(POSTGRES_DOWN);
  expect(error.message).toContain("the batch is not stored without them");
  // Nothing of the batch was stored, secret or not.
  expect(storedRows).toEqual([]);
}

beforeEach(() => {
  clockOffsetMs = 0;
  isSetReadable = true;
  listedProjectIds = new Set<string>([PROJECT_ID.toString().toLowerCase()]);
  unreadable = new Set<string>();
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

  // Which projects have each kind: the listed ones, unless it cannot be read.
  jest
    .spyOn(ConfiguredProjects, "readProjectIds")
    .mockImplementation(async (): Promise<Set<string>> => {
      if (!isSetReadable) {
        throw new Error(POSTGRES_DOWN);
      }

      return new Set<string>(listedProjectIds);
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
  // The project's scrub rules hide the secret.
  function readsTheProjectsRules(): void {
    stubReads(surface.loaders, (): Record<string, unknown> => {
      return { [surface.scrubRules]: surface.keysRule() };
    });
  }

  test("its scrub rules, which the project has, never read here and unreadable now: the batch is not stored, and the try after they can be read stores it scrubbed", async () => {
    surface.setup();
    readsTheProjectsRules();
    unreadable.add(surface.scrubRules);

    expectHeldBack(await thrownBy(surface.ingestSecret), surface);

    // Tried again while they still cannot be read: held back again.
    expectHeldBack(await thrownBy(surface.ingestSecret), surface);

    // Each try asked Postgres, as nothing read is kept of a read that failed.
    expect(readsOf(surface.scrubRules)).toBe(2);

    // They can be read again: the next try stores the batch, its secret hidden.
    unreadable.delete(surface.scrubRules);

    await surface.ingestSecret();
    surface.expectSecretHidden();
    expect(readsOf(surface.scrubRules)).toBe(3);

    // Read now: kept a minute, as any read is.
    resetStoredRows();
    await surface.ingestSecret();
    surface.expectSecretHidden();
    expect(readsOf(surface.scrubRules)).toBe(3);
  });

  test("which projects have them was read before Postgres went down entirely: still held back, never stored without them", async () => {
    surface.setup();
    readsTheProjectsRules();

    // The set is read, and the project's rules with it.
    await surface.ingestSecret();
    surface.expectSecretHidden();

    // The rules this server read are gone (as a cache full of other projects lets them go).
    PipelineCache.clearAll();

    // Postgres goes down: neither the set nor the rows can be read again.
    isSetReadable = false;
    unreadable.add(surface.scrubRules);
    moveClock(61_000);
    resetStoredRows();

    expectHeldBack(await thrownBy(surface.ingestSecret), surface);
  });

  test("a long outage: held back batch after batch, logged once a minute with how many since, and never as stored without them", async () => {
    surface.setup();
    readsTheProjectsRules();
    unreadable.add(surface.scrubRules);

    for (let batch: number = 0; batch < 3; batch++) {
      expectHeldBack(await thrownBy(surface.ingestSecret), surface);
      moveClock(5_000);
    }

    expect(heldBackLogs(surface)).toHaveLength(1);
    expect(heldBackLogs(surface)[0]).not.toContain("since the last report");

    // A minute on: logged again, with the two not logged since.
    moveClock(FAILED_LOAD_LOG_INTERVAL_MS);
    expectHeldBack(await thrownBy(surface.ingestSecret), surface);

    expect(heldBackLogs(surface)).toHaveLength(2);
    expect(heldBackLogs(surface)[1]).toContain(
      `(2 more batches were held back for their ${surface.scrubRules} since the last report)`,
    );

    // The error behind it is logged with it.
    expect(loggedWarnings).toContain(
      `Could not read the ${surface.scrubRules} of project ${PROJECT_ID.toString()}, which has some, and this server has never read them: the batch is not stored without them (${POSTGRES_DOWN}).`,
    );

    // Never said to be stored without them, and no error per batch.
    expect(wentWithoutLogs(surface, surface.scrubRules)).toEqual([]);
    expect(
      loggedErrors.filter((message: string): boolean => {
        return message.toLowerCase().includes("critical error");
      }),
    ).toEqual([]);
  });

  test("its other configurations unreadable, its scrub rules read: the batch goes without the others, as before, and is stored scrubbed", async () => {
    surface.setup();
    readsTheProjectsRules();

    for (const loader of surface.loaders) {
      if (loader.what !== surface.scrubRules) {
        unreadable.add(loader.what);
      }
    }

    await surface.ingestSecret();
    surface.expectSecretHidden();

    for (const loader of surface.loaders) {
      expect([
        loader.what,
        wentWithoutLogs(surface, loader.what).length,
      ]).toEqual([loader.what, loader.what === surface.scrubRules ? 0 : 1]);
    }

    expect(heldBackLogs(surface)).toEqual([]);
  });

  test("which projects have scrub rules never read either - Postgres down since this server started: stored without them, as before", async () => {
    surface.setup();
    readsTheProjectsRules();
    isSetReadable = false;

    for (const loader of surface.loaders) {
      unreadable.add(loader.what);
    }

    await surface.ingestSecret();

    // Not known to have any: refusing it would refuse every project's batches.
    expect(storedRows.length).toBeGreaterThan(0);
    expect(JSON.stringify(storedRows)).toContain(SECRET);
    expect(wentWithoutLogs(surface, surface.scrubRules)).toHaveLength(1);
    expect(heldBackLogs(surface)).toEqual([]);
  });

  test("read before on this server: the rules read last are used, not held back (#12532)", async () => {
    surface.setup();
    readsTheProjectsRules();

    await surface.ingestSecret();
    surface.expectSecretHidden();

    moveClock(61_000);
    unreadable.add(surface.scrubRules);
    resetStoredRows();

    await surface.ingestSecret();
    surface.expectSecretHidden();
    expect(readsOf(surface.scrubRules)).toBe(2);
    expect(heldBackLogs(surface)).toEqual([]);
  });

  test("the set says the project has none: its rows are not read, and the batch is stored", async () => {
    surface.setup();
    readsTheProjectsRules();
    listedProjectIds = new Set<string>();

    for (const loader of surface.loaders) {
      unreadable.add(loader.what);
    }

    await surface.ingestSecret();

    expect(storedRows.length).toBeGreaterThan(0);
    expect(readsOf(surface.scrubRules)).toBe(0);
    expect(heldBackLogs(surface)).toEqual([]);
  });
});

describe("the syslog a probe forwards", () => {
  const PROBE_SURFACE: Surface = SURFACES.find((surface: Surface): boolean => {
    return surface.name === "Probe syslog ingest";
  })!;

  const OTHER_PROJECT_ID: ObjectID = ObjectID.generate();
  const PROBE_ID: ObjectID = ObjectID.generate();
  const HEADER: string =
    "<165>1 2026-11-16T10:11:12.003Z web-01 checkout 4711 ID47 -";

  function message(sourceIpAddress: string, text: string): JSONObject {
    const line: string = `${HEADER} ${text}`;

    return {
      sourceIpAddress: sourceIpAddress,
      facility: 20,
      severity: 5,
      message: line,
      receivedAt: "2026-11-16T10:12:00.000Z",
      raw: line,
    };
  }

  let admit: SpyInstance<typeof TelemetryIngestionBudget.admit>;
  let insert: SpyInstance<typeof LogService.insertJsonRows>;

  beforeEach(() => {
    PROBE_SURFACE.setup();
    stubReads(PROBE_SURFACE.loaders, (): Record<string, unknown> => {
      return { "log scrub rules": logKeysRule() };
    });

    admit = jest.spyOn(TelemetryIngestionBudget, "admit");
    insert = jest.spyOn(LogService, "insertJsonRows");
  });

  test("a batch held back is counted against no budget and writes nothing; the batch sent again is counted and written once", async () => {
    unreadable.add("log scrub rules");

    expectHeldBack(await thrownBy(PROBE_SURFACE.ingestSecret), PROBE_SURFACE);
    expect(admit).not.toHaveBeenCalled();
    expect(insert).not.toHaveBeenCalled();

    unreadable.delete("log scrub rules");

    await PROBE_SURFACE.ingestSecret();
    PROBE_SURFACE.expectSecretHidden();
    expect(admit).toHaveBeenCalledTimes(1);
    expect(insert).toHaveBeenCalledTimes(1);
  });

  test("a batch with another project's lines in it is held back whole, and the batch sent again stores each line once", async () => {
    // The lines from 10.0.0.9 are the project's; those from 10.0.0.10 another's, with no rules.
    jest.spyOn(SyslogDeviceMatcher, "attribute").mockImplementation((async (
      _probe: unknown,
      source: { sourceIpAddress: string },
    ): Promise<unknown> => {
      return {
        devices: [],
        unmatchedProjectId:
          source.sourceIpAddress === "10.0.0.9" ? PROJECT_ID : OTHER_PROJECT_ID,
      };
    }) as never);

    const batch: Array<JSONObject> = [
      message("10.0.0.10", "link up on port 3"),
      message("10.0.0.9", `{"event":"login","password":"${SECRET}"}`),
    ];

    unreadable.add("log scrub rules");

    expectHeldBack(
      await thrownBy(async (): Promise<void> => {
        await ProbeSyslogIngestService.processSyslogMessages(PROBE_ID, batch);
      }),
      PROBE_SURFACE,
    );
    expect(insert).not.toHaveBeenCalled();

    unreadable.delete("log scrub rules");

    await ProbeSyslogIngestService.processSyslogMessages(PROBE_ID, batch);

    expect(insert).toHaveBeenCalledTimes(1);
    expect(
      storedRows
        .map((row: JSONObject): string => {
          return `${String(row["projectId"])} ${String(row["body"])}`;
        })
        .sort(),
    ).toEqual(
      [
        `${OTHER_PROJECT_ID.toString()} link up on port 3`,
        `${PROJECT_ID.toString()} {"event":"login","password":"[REDACTED]"}`,
      ].sort(),
    );
  });
});

describe("a session replay chunk's scrub rules", () => {
  const LOG_SCRUB_RULES: Array<Loader> = [
    {
      what: "log scrub rules",
      service: LogScrubRuleService as unknown as Loaders,
      method: "loadScrubRules",
      fromDatabase: "loadScrubRulesFromDatabase",
    },
  ];

  test("which the project has, never read here and unreadable now: the load throws, so the chunk is not stored, as before", async () => {
    stubReads(LOG_SCRUB_RULES, (): Record<string, unknown> => {
      return { "log scrub rules": logKeysRule() };
    });
    unreadable.add("log scrub rules");

    const thrown: unknown = await thrownBy(async (): Promise<void> => {
      await SessionReplayScrubService.loadRules(
        PROJECT_ID,
        ObjectID.generate(),
      );
    });

    expect(isScrubRulesUnreadable(thrown)).toBe(true);
    expect((thrown as Error).message).toContain(POSTGRES_DOWN);
  });
});
