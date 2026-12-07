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

import {
  forgetLoggedProjectConfigFailures,
  loadProjectConfigOrNone,
} from "../../FeatureSet/Telemetry/Utils/ProjectConfigLoad";
import OTelIngestService, {
  TelemetryServiceMetadata,
} from "Common/Server/Services/OpenTelemetryIngestService";
import logger from "Common/Server/Utils/Logger";
import SyslogDeviceMatcher from "Common/Server/Utils/Syslog/SyslogDeviceMatcher";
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
  Held,
  Loader,
  PROJECT_ID,
  SERVICE_METADATA,
  SURFACES,
  Surface,
  answerLoaders,
  holdLoaders,
  nextTurn,
  resetStoredRows,
} from "./ProjectConfigSurfacesHarness";

/*
 * ---------------------------------------------------------------------------
 * A BATCH LOADS ITS PROJECT'S CONFIGURATIONS AT ONCE, EACH ON ITS OWN (#12281).
 *
 * Every surface that ingests logs or traces - OTLP logs and traces,
 * Fluentd, syslog posted over HTTP and the syslog a probe forwards - loads
 * its project's pipelines, drop filters and scrub rules (and, for traces,
 * its LLM model prices) for each batch. Pinned, for each:
 *
 *   - one that cannot be read is skipped, and logged, and costs the batch
 *     only itself: its secrets are still hidden by its scrub rules, and its
 *     drop filters still drop. OTLP loaded them together, so that one that
 *     failed - the LLM model prices, say - left the batch with none of them;
 *     Fluentd and syslog one after another, so that a pipeline load that
 *     failed skipped the drop filters and scrub rules after it;
 *   - they are all asked for before any has answered: a batch waits for the
 *     slowest, not for each in turn.
 *
 * Only the persistence edges and the loaders themselves are replaced.
 * ---------------------------------------------------------------------------
 */

let loggedErrors: Array<string>;

beforeEach(() => {
  resetStoredRows();
  loggedErrors = [];
  // Each failure is logged once a minute at most: a fresh minute (#12532).
  forgetLoggedProjectConfigFailures();

  // The service a Fluentd or syslog batch names (OTLP resolves its own).
  jest
    .spyOn(OTelIngestService, "telemetryServiceFromName")
    .mockResolvedValue(
      SERVICE_METADATA as unknown as TelemetryServiceMetadata as never,
    );

  jest.spyOn(logger, "error").mockImplementation(((message: unknown): void => {
    loggedErrors.push(
      message instanceof Error ? message.message : String(message),
    );
  }) as never);
});

afterEach(() => {
  jest.restoreAllMocks();
  SyslogDeviceMatcher.clearCaches();
});

describe.each(
  SURFACES.map((surface: Surface): [string, Surface] => {
    return [surface.name, surface];
  }),
)("%s", (_name: string, surface: Surface) => {
  test("with its configurations read: the secret is hidden and the drop filter drops (the baseline)", async () => {
    surface.setup();
    answerLoaders(surface, { [surface.scrubRules]: surface.keysRule() });

    await surface.ingestSecret();
    surface.expectSecretHidden();

    resetStoredRows();
    answerLoaders(surface, { [surface.dropFilters]: surface.dropFirst() });
    await surface.ingestTwo();
    expect(surface.storedNames()).toEqual(["keep me"]);
  });

  test("every other configuration cannot be read: the batch is stored, its secret still hidden by its scrub rules", async () => {
    surface.setup();

    const answers: Record<string, unknown | Error> = {};

    for (const loader of surface.loaders) {
      answers[loader.what] =
        loader.what === surface.scrubRules
          ? surface.keysRule()
          : new Error(`${loader.what} cannot be read`);
    }

    answerLoaders(surface, answers);

    await surface.ingestSecret();
    surface.expectSecretHidden();

    // Each one that failed is logged, by name; the scrub rules are not.
    for (const loader of surface.loaders) {
      const logged: boolean = loggedErrors.includes(
        `${surface.name}: could not load the ${loader.what} of project ${PROJECT_ID.toString()}; this batch is ingested without them`,
      );

      expect([loader.what, logged]).toEqual([
        loader.what,
        loader.what !== surface.scrubRules,
      ]);
    }
  });

  test("its scrub rules cannot be read: the batch is still stored, and its drop filters still drop", async () => {
    surface.setup();

    const answers: Record<string, unknown | Error> = {};

    for (const loader of surface.loaders) {
      if (loader.what === surface.dropFilters) {
        answers[loader.what] = surface.dropFirst();
      } else if (
        loader.what !== "log pipelines" &&
        loader.what !== "trace pipelines"
      ) {
        // The scrub rules, and the LLM model prices of a trace batch.
        answers[loader.what] = new Error(`${loader.what} cannot be read`);
      }
    }

    answerLoaders(surface, answers);

    await surface.ingestTwo();

    expect(surface.storedNames()).toEqual(["keep me"]);
    expect(loggedErrors).toContain(
      `${surface.name}: could not load the ${surface.scrubRules} of project ${PROJECT_ID.toString()}; this batch is ingested without them`,
    );
  });

  test("all its configurations are asked for before any has answered", async () => {
    surface.setup();
    const held: Map<string, Held> = holdLoaders(surface);

    let ingested: boolean = false;
    const ingest: Promise<void> = surface.ingestSecret().then(() => {
      ingested = true;
    });

    // Until every loader is asked - or the batch, held, stops asking.
    for (
      let turn: number = 0;
      turn < 50 && held.size < surface.loaders.length;
      turn++
    ) {
      await nextTurn();
    }

    expect(Array.from(held.keys()).sort()).toEqual(
      surface.loaders
        .map((loader: Loader): string => {
          return loader.what;
        })
        .sort(),
    );
    expect(ingested).toBe(false);

    for (const loader of surface.loaders) {
      held
        .get(loader.what)!
        .release(loader.what === surface.scrubRules ? surface.keysRule() : []);
    }

    await ingest;
    surface.expectSecretHidden();
  });
});

describe("loadProjectConfigOrNone", () => {
  const projectId: ObjectID = ObjectID.generate();

  test("answers what the load answers, and logs nothing", async () => {
    const value: Array<string> = ["a rule"];

    expect(
      await loadProjectConfigOrNone<Array<string>>({
        surface: "OTLP logs",
        what: "log scrub rules",
        projectId: projectId,
        load: (): Promise<Array<string>> => {
          return Promise.resolve(value);
        },
        none: [],
      }),
    ).toBe(value);
    expect(loggedErrors).toEqual([]);
  });

  test("a load that fails answers none, and is logged with what, for which project, and why", async () => {
    const none: Array<string> = [];

    expect(
      await loadProjectConfigOrNone<Array<string>>({
        surface: "OTLP traces",
        what: "LLM model prices",
        projectId: projectId,
        load: (): Promise<Array<string>> => {
          return Promise.reject(new Error("connection terminated"));
        },
        none: none,
      }),
    ).toBe(none);
    expect(loggedErrors).toEqual([
      `OTLP traces: could not load the LLM model prices of project ${projectId.toString()}; this batch is ingested without them`,
      "connection terminated",
    ]);
  });

  test("a load that throws before it returns a promise answers none too", async () => {
    expect(
      await loadProjectConfigOrNone<Array<string>>({
        surface: "Syslog ingest",
        what: "log pipelines",
        projectId: projectId,
        load: (): Promise<Array<string>> => {
          throw new Error("not connected");
        },
        none: [],
      }),
    ).toEqual([]);
    expect(loggedErrors).toHaveLength(2);
  });
});
