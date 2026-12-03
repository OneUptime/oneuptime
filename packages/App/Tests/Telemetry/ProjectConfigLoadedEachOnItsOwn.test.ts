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

import FluentLogsIngestService from "../../FeatureSet/Telemetry/Services/FluentLogsIngestService";
import LlmModelPriceService from "../../FeatureSet/Telemetry/Services/LlmModelPriceService";
import LogDropFilterService, {
  LoadedLogDropFilter,
} from "../../FeatureSet/Telemetry/Services/LogDropFilterService";
import LogPipelineService from "../../FeatureSet/Telemetry/Services/LogPipelineService";
import LogScrubRuleService from "../../FeatureSet/Telemetry/Services/LogScrubRuleService";
import OtelLogsIngestService from "../../FeatureSet/Telemetry/Services/OtelLogsIngestService";
import OtelTracesIngestService from "../../FeatureSet/Telemetry/Services/OtelTracesIngestService";
import ProbeSyslogIngestService from "../../FeatureSet/Telemetry/Services/ProbeSyslogIngestService";
import SyslogIngestService from "../../FeatureSet/Telemetry/Services/SyslogIngestService";
import TraceDropFilterService, {
  LoadedTraceDropFilter,
} from "../../FeatureSet/Telemetry/Services/TraceDropFilterService";
import TracePipelineService from "../../FeatureSet/Telemetry/Services/TracePipelineService";
import TraceScrubRuleService from "../../FeatureSet/Telemetry/Services/TraceScrubRuleService";
import ExceptionUtil from "../../FeatureSet/Telemetry/Utils/Exception";
import { compileFilter } from "../../FeatureSet/Telemetry/Utils/LogFilterEvaluator";
import { loadProjectConfigOrNone } from "../../FeatureSet/Telemetry/Utils/ProjectConfigLoad";
import LogDropFilter from "Common/Models/DatabaseModels/LogDropFilter";
import LogScrubRule from "Common/Models/DatabaseModels/LogScrubRule";
import TraceDropFilter from "Common/Models/DatabaseModels/TraceDropFilter";
import TraceScrubRule from "Common/Models/DatabaseModels/TraceScrubRule";
import TelemetryIngestionDisabled from "Common/Server/Middleware/TelemetryIngestionDisabled";
import LogService from "Common/Server/Services/LogService";
import NetworkDeviceService from "Common/Server/Services/NetworkDeviceService";
import OTelIngestService, {
  TelemetryServiceMetadata,
} from "Common/Server/Services/OpenTelemetryIngestService";
import { ExpressRequest } from "Common/Server/Utils/Express";
import logger from "Common/Server/Utils/Logger";
import SyslogDeviceMatcher from "Common/Server/Utils/Syslog/SyslogDeviceMatcher";
import TelemetryFanInWriter from "Common/Server/Utils/Telemetry/TelemetryFanInWriter";
import { JSONObject } from "Common/Types/JSON";
import LogDropFilterAction from "Common/Types/Log/LogDropFilterAction";
import LogScrubAction from "Common/Types/Log/LogScrubAction";
import LogScrubField from "Common/Types/Log/LogScrubField";
import LogScrubPatternType from "Common/Types/Log/LogScrubPatternType";
import ObjectID from "Common/Types/ObjectID";
import { ScrubRegExp } from "Common/Types/Telemetry/ScrubRule";
import ServiceType from "Common/Types/Telemetry/ServiceType";
import TraceDropFilterAction from "Common/Types/Trace/TraceDropFilterAction";
import TraceScrubAction from "Common/Types/Trace/TraceScrubAction";
import TraceScrubField from "Common/Types/Trace/TraceScrubField";
import TraceScrubPatternType from "Common/Types/Trace/TraceScrubPatternType";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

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

const PROJECT_ID: ObjectID = ObjectID.generate();
const SERVICE_ID: ObjectID = ObjectID.generate();
const PROBE_ID: ObjectID = ObjectID.generate();
const SERVICE_NAME: string = "checkout";

const SECRET: string = "hunter2-do-not-store";

const TIME_MS: number = Date.UTC(2026, 10, 16, 10, 11, 12, 0);
const TIME_NANO: string = `${TIME_MS}000000`;
const END_NANO: string = `${TIME_MS + 1500}000000`;
const TRACE_ID_HEX: string = "0af7651916cd43dd8448eb211c80319c";
const SPAN_ID_HEX: string = "b7ad6b7169203331";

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
];

const SERVICE_METADATA: JSONObject = {
  serviceName: SERVICE_NAME,
  primaryEntityId: SERVICE_ID,
  primaryEntityType: ServiceType.OpenTelemetry,
  dataRententionInDays: 15,
  serviceRetentionConfig: null,
  serviceRetentionInDays: null,
  projectRetentionConfig: null,
  projectRetentionInDays: 15,
} as unknown as JSONObject;

// The rows each surface hands storage.
let storedRows: Array<JSONObject>;

// --- the project's configurations ------------------------------------------

function logKeysRule(): unknown {
  const rule: LogScrubRule = new LogScrubRule();
  rule.name = "secrets";
  rule.patternType = LogScrubPatternType.SensitiveKeys;
  rule.scrubAction = LogScrubAction.Redact;
  rule.fieldsToScrub = LogScrubField.Both;

  const regex: ScrubRegExp | null = (
    LogScrubRuleService as unknown as {
      getRegexForPattern: (patternType: string) => ScrubRegExp | null;
    }
  ).getRegexForPattern(LogScrubPatternType.SensitiveKeys);

  expect(regex).not.toBeNull();

  return [{ rule: rule, regex: regex }];
}

function traceKeysRule(): unknown {
  const rule: TraceScrubRule = new TraceScrubRule();
  rule.name = "secrets";
  rule.patternType = TraceScrubPatternType.SensitiveKeys;
  rule.scrubAction = TraceScrubAction.Redact;
  rule.fieldsToScrub = TraceScrubField.All;

  const regex: ScrubRegExp | null = (
    TraceScrubRuleService as unknown as {
      getRegexForPattern: (patternType: string) => ScrubRegExp | null;
    }
  ).getRegexForPattern(TraceScrubPatternType.SensitiveKeys);

  expect(regex).not.toBeNull();

  return [{ rule: rule, regex: regex }];
}

/*
 * A drop filter with no id: recordDrop() returns at once without one,
 * keeping the drop recorder (and its Redis) out of this suite.
 */
function logDropFilter(filterQuery: string): unknown {
  const filter: LogDropFilter = new LogDropFilter();
  filter.action = LogDropFilterAction.Drop;

  const loaded: LoadedLogDropFilter = {
    filter: filter,
    compiledFilter: compileFilter(filterQuery, { emptyQueryMatches: false }),
    projectId: PROJECT_ID,
  } as LoadedLogDropFilter;

  return [loaded];
}

function traceDropFilter(filterQuery: string): unknown {
  const filter: TraceDropFilter = new TraceDropFilter();
  filter.action = TraceDropFilterAction.Drop;

  const loaded: LoadedTraceDropFilter = {
    filter: filter,
    compiledFilter: compileFilter(filterQuery, { emptyQueryMatches: false }),
    projectId: PROJECT_ID,
  } as LoadedTraceDropFilter;

  return [loaded];
}

// --- the surfaces -----------------------------------------------------------

type Loaders = Record<string, (...args: Array<unknown>) => unknown>;

interface Loader {
  // What it loads, as the log names it.
  what: string;
  service: Loaders;
  method: string;
}

interface Surface {
  // As the log names it.
  name: string;
  loaders: Array<Loader>;
  // The loader of the scrub rules, and the rules: one Sensitive Keys rule.
  scrubRules: string;
  keysRule: () => unknown;
  // The loader of the drop filters, and filters dropping the batch's first record.
  dropFilters: string;
  dropFirst: () => unknown;
  // The surface's own edges: discovery, devices, storage.
  setup: () => void;
  // One record, with SECRET under a key the rule hides.
  ingestSecret: () => Promise<void>;
  // The secret hidden in what was stored.
  expectSecretHidden: () => void;
  // Two records, "drop me" and then "keep me".
  ingestTwo: () => Promise<void>;
  // The body, or the name, each stored row carries.
  storedNames: () => Array<unknown>;
}

const LOG_LOADERS: Array<Loader> = [
  {
    what: "log pipelines",
    service: LogPipelineService as unknown as Loaders,
    method: "loadPipelines",
  },
  {
    what: "log drop filters",
    service: LogDropFilterService as unknown as Loaders,
    method: "loadDropFilters",
  },
  {
    what: "log scrub rules",
    service: LogScrubRuleService as unknown as Loaders,
    method: "loadScrubRules",
  },
];

const TRACE_LOADERS: Array<Loader> = [
  {
    what: "trace drop filters",
    service: TraceDropFilterService as unknown as Loaders,
    method: "loadDropFilters",
  },
  {
    what: "trace scrub rules",
    service: TraceScrubRuleService as unknown as Loaders,
    method: "loadScrubRules",
  },
  {
    what: "trace pipelines",
    service: TracePipelineService as unknown as Loaders,
    method: "loadPipelines",
  },
  {
    what: "LLM model prices",
    service: LlmModelPriceService as unknown as Loaders,
    method: "loadModelPrices",
  },
];

function captureFanIn(): void {
  jest.spyOn(TelemetryFanInWriter, "submit").mockImplementation((async (
    _target: unknown,
    rows: Array<JSONObject>,
  ): Promise<{ flushed: Promise<void> }> => {
    storedRows.push(...rows);
    return { flushed: Promise.resolve() };
  }) as never);
}

function setupOtlp(service: unknown): void {
  const ingest: Record<string, () => Promise<unknown>> = service as Record<
    string,
    () => Promise<unknown>
  >;

  for (const method of AUTO_DISCOVERY_METHODS) {
    jest.spyOn(ingest, method).mockResolvedValue(null);
  }

  jest
    .spyOn(ingest, "resolveTelemetryResource")
    .mockResolvedValue(SERVICE_METADATA);
  captureFanIn();
  jest
    .spyOn(ExceptionUtil, "saveOrUpdateTelemetryExceptionsBatch")
    .mockResolvedValue(undefined);
  jest.spyOn(ExceptionUtil, "pauseBeforeLookupRetry").mockResolvedValue();
  jest.spyOn(TelemetryIngestionDisabled, "isDisabled").mockReturnValue(false);
}

function otlpLogsRequest(
  records: Array<{ body: string; attributes?: Array<JSONObject> }>,
): ExpressRequest {
  return {
    projectId: PROJECT_ID,
    body: {
      resourceLogs: [
        {
          resource: {
            attributes: [
              { key: "service.name", value: { stringValue: SERVICE_NAME } },
            ],
          },
          scopeLogs: [
            {
              scope: { name: "otel-lib", version: "7.7.7" },
              logRecords: records.map(
                (record: {
                  body: string;
                  attributes?: Array<JSONObject>;
                }): JSONObject => {
                  return {
                    timeUnixNano: TIME_NANO,
                    severityNumber: 9,
                    traceId: TRACE_ID_HEX,
                    spanId: SPAN_ID_HEX,
                    body: { stringValue: record.body },
                    attributes: record.attributes ?? [],
                  };
                },
              ),
            },
          ],
        },
      ],
    },
    headers: {},
  } as unknown as ExpressRequest;
}

function otlpTracesRequest(
  spans: Array<{ name: string; attributes?: Array<JSONObject> }>,
): ExpressRequest {
  return {
    projectId: PROJECT_ID,
    body: {
      resourceSpans: [
        {
          resource: {
            attributes: [
              { key: "service.name", value: { stringValue: SERVICE_NAME } },
            ],
          },
          scopeSpans: [
            {
              scope: { name: "otel-lib", version: "7.7.7" },
              spans: spans.map(
                (
                  span: { name: string; attributes?: Array<JSONObject> },
                  index: number,
                ): JSONObject => {
                  return {
                    traceId: TRACE_ID_HEX,
                    spanId: `b7ad6b716920333${index}`,
                    parentSpanId: "",
                    name: span.name,
                    kind: 2,
                    startTimeUnixNano: TIME_NANO,
                    endTimeUnixNano: END_NANO,
                    status: { code: 1, message: "" },
                    attributes: span.attributes ?? [],
                    events: [],
                    links: [],
                  };
                },
              ),
            },
          ],
        },
      ],
    },
    headers: {},
  } as unknown as ExpressRequest;
}

const SECRET_ATTRIBUTE: JSONObject = {
  key: "db.password",
  value: { stringValue: SECRET },
};

function expectSecretNowhere(): void {
  expect(storedRows.length).toBeGreaterThan(0);
  expect(JSON.stringify(storedRows)).not.toContain(SECRET);
  expect(JSON.stringify(storedRows)).toContain("[REDACTED]");
}

const SYSLOG_HEADER: string =
  "<165>1 2026-11-16T10:11:12.003Z web-01 checkout 4711 ID47 -";
const SYSLOG_SECRET_MESSAGE: string = `{"event":"login","password":"${SECRET}"}`;
const SYSLOG_SECRET_HIDDEN: string =
  '{"event":"login","password":"[REDACTED]"}';

function expectSyslogSecretHidden(): void {
  expect(storedRows).toHaveLength(1);
  expect(storedRows[0]!["body"]).toBe(SYSLOG_SECRET_HIDDEN);
}

async function fluentIngest(entries: Array<JSONObject>): Promise<void> {
  await FluentLogsIngestService.processFluentLogsFromQueue({
    projectId: PROJECT_ID,
    body: { entries: entries },
    headers: { "x-oneuptime-service-name": SERVICE_NAME },
  } as unknown as ExpressRequest);
}

async function syslogIngest(messages: Array<string>): Promise<void> {
  await SyslogIngestService.processSyslogFromQueue({
    projectId: PROJECT_ID,
    body: {
      messages: messages.map((message: string): string => {
        return `${SYSLOG_HEADER} ${message}`;
      }),
    },
    headers: {},
    query: {},
  } as unknown as ExpressRequest);
}

async function probeSyslogIngest(messages: Array<string>): Promise<void> {
  await ProbeSyslogIngestService.processSyslogMessages(
    PROBE_ID,
    messages.map((message: string) => {
      const line: string = `${SYSLOG_HEADER} ${message}`;

      return {
        sourceIpAddress: "10.0.0.9",
        facility: 20,
        severity: 5,
        message: line,
        receivedAt: "2026-11-16T10:12:00.000Z",
        raw: line,
      };
    }),
  );
}

function storedBodies(): Array<unknown> {
  return storedRows.map((row: JSONObject): unknown => {
    return row["body"];
  });
}

const SURFACES: Array<Surface> = [
  {
    name: "OTLP logs",
    loaders: LOG_LOADERS,
    scrubRules: "log scrub rules",
    keysRule: logKeysRule,
    dropFilters: "log drop filters",
    dropFirst: (): unknown => {
      return logDropFilter("body = 'drop me'");
    },
    setup: (): void => {
      setupOtlp(OtelLogsIngestService);
    },
    ingestSecret: async (): Promise<void> => {
      await OtelLogsIngestService.processLogsFromQueue(
        otlpLogsRequest([
          {
            body: `{"user":"ada","password":"${SECRET}"}`,
            attributes: [SECRET_ATTRIBUTE],
          },
        ]) as never,
      );
    },
    expectSecretHidden: expectSecretNowhere,
    ingestTwo: async (): Promise<void> => {
      await OtelLogsIngestService.processLogsFromQueue(
        otlpLogsRequest([{ body: "drop me" }, { body: "keep me" }]) as never,
      );
    },
    storedNames: storedBodies,
  },
  {
    name: "OTLP traces",
    loaders: TRACE_LOADERS,
    scrubRules: "trace scrub rules",
    keysRule: traceKeysRule,
    dropFilters: "trace drop filters",
    dropFirst: (): unknown => {
      return traceDropFilter("name = 'drop me'");
    },
    setup: (): void => {
      setupOtlp(OtelTracesIngestService);
    },
    ingestSecret: async (): Promise<void> => {
      await OtelTracesIngestService.processTracesFromQueue(
        otlpTracesRequest([
          { name: "GET /checkout", attributes: [SECRET_ATTRIBUTE] },
        ]) as never,
      );
    },
    expectSecretHidden: expectSecretNowhere,
    ingestTwo: async (): Promise<void> => {
      await OtelTracesIngestService.processTracesFromQueue(
        otlpTracesRequest([{ name: "drop me" }, { name: "keep me" }]) as never,
      );
    },
    storedNames: (): Array<unknown> => {
      return storedRows.map((row: JSONObject): unknown => {
        return row["name"];
      });
    },
  },
  {
    name: "Fluent logs ingest",
    loaders: LOG_LOADERS,
    scrubRules: "log scrub rules",
    keysRule: logKeysRule,
    dropFilters: "log drop filters",
    dropFirst: (): unknown => {
      return logDropFilter("body = 'drop me'");
    },
    setup: (): void => {
      captureFanIn();
    },
    ingestSecret: async (): Promise<void> => {
      await fluentIngest([
        {
          message: "login requested",
          request: { body: `{"username":"ada","password":"${SECRET}"}` },
        },
      ]);
    },
    expectSecretHidden: expectSecretNowhere,
    ingestTwo: async (): Promise<void> => {
      await fluentIngest([{ message: "drop me" }, { message: "keep me" }]);
    },
    storedNames: storedBodies,
  },
  {
    name: "Syslog ingest",
    loaders: LOG_LOADERS,
    scrubRules: "log scrub rules",
    keysRule: logKeysRule,
    dropFilters: "log drop filters",
    dropFirst: (): unknown => {
      return logDropFilter("body = 'drop me'");
    },
    setup: (): void => {
      jest.spyOn(NetworkDeviceService, "findBy").mockResolvedValue([] as never);
      captureFanIn();
    },
    ingestSecret: async (): Promise<void> => {
      await syslogIngest([SYSLOG_SECRET_MESSAGE]);
    },
    expectSecretHidden: expectSyslogSecretHidden,
    ingestTwo: async (): Promise<void> => {
      await syslogIngest(["drop me", "keep me"]);
    },
    storedNames: storedBodies,
  },
  {
    name: "Probe syslog ingest",
    loaders: LOG_LOADERS,
    scrubRules: "log scrub rules",
    keysRule: logKeysRule,
    dropFilters: "log drop filters",
    dropFirst: (): unknown => {
      return logDropFilter("body = 'drop me'");
    },
    setup: (): void => {
      jest
        .spyOn(SyslogDeviceMatcher, "getProbe")
        .mockResolvedValue({ id: PROBE_ID, projectId: PROJECT_ID } as never);
      jest.spyOn(SyslogDeviceMatcher, "attribute").mockResolvedValue({
        devices: [],
        unmatchedProjectId: PROJECT_ID,
      } as never);
      jest.spyOn(LogService, "insertJsonRows").mockImplementation((async (
        rows: Array<JSONObject>,
      ): Promise<void> => {
        storedRows.push(...rows);
      }) as never);
    },
    ingestSecret: async (): Promise<void> => {
      await probeSyslogIngest([SYSLOG_SECRET_MESSAGE]);
    },
    expectSecretHidden: expectSyslogSecretHidden,
    ingestTwo: async (): Promise<void> => {
      await probeSyslogIngest(["drop me", "keep me"]);
    },
    storedNames: storedBodies,
  },
];

// --- the loaders, replaced --------------------------------------------------

interface Held {
  release: (value: unknown) => void;
  fail: (error: Error) => void;
}

// What each loader of the surface answers: a value, or an error.
function answerLoaders(
  surface: Surface,
  answers: Record<string, unknown | Error>,
): void {
  for (const loader of surface.loaders) {
    const answer: unknown | Error =
      loader.what in answers ? answers[loader.what] : [];

    jest
      .spyOn(loader.service, loader.method)
      .mockImplementation(async (): Promise<unknown> => {
        if (answer instanceof Error) {
          throw answer;
        }

        return answer;
      });
  }
}

// Each loader answers only when the test says: what it was asked, held.
function holdLoaders(surface: Surface): Map<string, Held> {
  const held: Map<string, Held> = new Map<string, Held>();

  for (const loader of surface.loaders) {
    jest
      .spyOn(loader.service, loader.method)
      .mockImplementation((): Promise<unknown> => {
        return new Promise<unknown>(
          (
            resolve: (value: unknown) => void,
            reject: (error: Error) => void,
          ) => {
            held.set(loader.what, { release: resolve, fail: reject });
          },
        );
      });
  }

  return held;
}

async function nextTurn(): Promise<void> {
  await new Promise<void>((resolve: () => void) => {
    setImmediate(resolve);
  });
}

let loggedErrors: Array<string>;

beforeEach(() => {
  storedRows = [];
  loggedErrors = [];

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

    storedRows = [];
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
