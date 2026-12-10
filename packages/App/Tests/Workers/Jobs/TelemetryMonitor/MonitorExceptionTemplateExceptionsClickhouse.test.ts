import ObjectID from "Common/Types/ObjectID";
import OneUptimeDate from "Common/Types/Date";
import { JSONObject } from "Common/Types/JSON";
import URL from "Common/Types/API/URL";
import Includes from "Common/Types/BaseDatabase/Includes";
import PositiveNumber from "Common/Types/PositiveNumber";
import MonitorType from "Common/Types/Monitor/MonitorType";
import MonitorCriteria from "Common/Types/Monitor/MonitorCriteria";
import MonitorCriteriaInstance from "Common/Types/Monitor/MonitorCriteriaInstance";
import { CheckOn, FilterType } from "Common/Types/Monitor/CriteriaFilter";
import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import ExceptionInstance from "Common/Models/AnalyticsModels/ExceptionInstance";
import TelemetryException from "Common/Models/DatabaseModels/TelemetryException";
import MonitorStep from "Common/Types/Monitor/MonitorStep";
import MonitorStepExceptionMonitor, {
  MonitorStepExceptionMonitorUtil,
} from "Common/Types/Monitor/MonitorStepExceptionMonitor";
import ExceptionMonitorResponse from "Common/Types/Monitor/ExceptionMonitor/ExceptionMonitorResponse";
import ServiceType from "Common/Types/Telemetry/ServiceType";
import { ClickHouseClientConfigOptions } from "Common/Server/Infrastructure/ClickhouseConfig";
import ClickhouseDatabase, {
  ClickhouseClient,
} from "Common/Server/Infrastructure/ClickhouseDatabase";
import StatementGenerator from "Common/Server/Utils/AnalyticsDatabase/StatementGenerator";
import { Statement } from "Common/Server/Utils/AnalyticsDatabase/Statement";
import {
  afterAll,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * ------------------------------------------------------------------
 * What an Exceptions monitor's incident or alert says of its exceptions
 * ({{exceptions}}, #12517), against a real ClickHouse server.
 *
 * Common's unit tests pin the statement countPerFingerprint runs and the
 * reader's logic over exceptions kept in memory. What they cannot show is
 * what the statement COUNTS: whether the per-exception counts are the very
 * occurrences the monitor counted - the window's, the project's, the
 * monitor's filters, never a repeat of a crash, never a resolved
 * exception's - and whether "the environment of its newest occurrence" is.
 * So this suite runs monitorException, the exact function the telemetry
 * monitor worker calls, then reads the exceptions its check registered and
 * renders an incident's words from them, over rows in a table built from
 * the real ExceptionInstance model. The exception groups (Postgres) are
 * kept in memory.
 *
 * Opt in locally by pointing TEST_CLICKHOUSE_URL at a disposable server:
 *
 *   docker run -d --rm -p 18124:8123 -e CLICKHOUSE_PASSWORD=test \
 *     clickhouse/clickhouse-server:26.7
 *   TEST_CLICKHOUSE_URL=http://default:test@localhost:18124 \
 *     npx jest Tests/Workers/Jobs/TelemetryMonitor/MonitorExceptionTemplateExceptionsClickhouse.test.ts
 *
 * The App Test workflow provides the server; the guard at the bottom fails
 * the run there if it ever goes missing.
 * ------------------------------------------------------------------
 */

// Keep the heavy worker module from touching Redis at import time.
jest.mock("Common/Server/Infrastructure/Queue", () => {
  return {
    __esModule: true,
    default: { addJob: jest.fn() },
    QueueName: { Telemetry: "Telemetry" },
  };
});

/*
 * The worker transitively loads the native `isolated-vm` addon through the
 * criteria evaluator. Nothing here evaluates JavaScript expressions.
 */
jest.mock("Common/Server/Utils/VM/VMRunner", () => {
  return { __esModule: true, default: {} };
});

// The exception groups live in Postgres: kept in memory below.
jest.mock("Common/Server/Services/TelemetryExceptionService", () => {
  return {
    __esModule: true,
    default: {
      getResolvedOrArchivedFingerprints: jest.fn(),
      countBy: jest.fn(),
      findBy: jest.fn(),
      findByOccurrenceFingerprints: jest.fn(),
      getGroupFingerprints: jest.fn(),
    },
  };
});

// The services' names live in Postgres too.
jest.mock(
  "Common/Server/Utils/TelemetryUsage/TelemetryUsageResourceNames",
  () => {
    return {
      __esModule: true,
      default: { resolve: jest.fn() },
    };
  },
);

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

import DatabaseConfig from "Common/Server/DatabaseConfig";
import ExceptionInstanceService from "Common/Server/Services/ExceptionInstanceService";
import TelemetryExceptionService from "Common/Server/Services/TelemetryExceptionService";
import TelemetryUsageResourceNames from "Common/Server/Utils/TelemetryUsage/TelemetryUsageResourceNames";
import ExceptionMonitorTemplateExceptions from "Common/Server/Utils/Monitor/ExceptionMonitorTemplateExceptions";
import MonitorRecordText, {
  MonitorRecordTextResult,
} from "Common/Server/Utils/Monitor/MonitorRecordText";
import MonitorTemplateUtil from "Common/Server/Utils/Monitor/MonitorTemplateUtil";
import logger from "Common/Server/Utils/Logger";
import FeedMarkdown from "Common/Utils/Markdown/FeedMarkdown";
import { monitorException } from "../../../../FeatureSet/Workers/Jobs/TelemetryMonitor/MonitorTelemetryMonitor";

const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];

jest.setTimeout(120000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;

const database: string = `exception_template_test_${process.pid}_${Date.now()}`;

const resolvedFingerprints: jest.MockedFunction<
  typeof TelemetryExceptionService.getResolvedOrArchivedFingerprints
> = jest.mocked(TelemetryExceptionService.getResolvedOrArchivedFingerprints);
const groupCount: jest.MockedFunction<
  typeof TelemetryExceptionService.countBy
> = jest.mocked(TelemetryExceptionService.countBy);
const groupFind: jest.Mock =
  TelemetryExceptionService.findBy as unknown as jest.Mock;
const groupsByFingerprint: jest.Mock =
  TelemetryExceptionService.findByOccurrenceFingerprints as unknown as jest.Mock;
const groupFingerprints: jest.Mock =
  TelemetryExceptionService.getGroupFingerprints as unknown as jest.Mock;
const serviceNames: jest.MockedFunction<
  typeof TelemetryUsageResourceNames.resolve
> = jest.mocked(TelemetryUsageResourceNames.resolve);

const projectId: ObjectID = new ObjectID("1251700000000000000000a1");
const otherProjectId: ObjectID = new ObjectID("1251700000000000000000a2");
const checkoutServiceId: ObjectID = new ObjectID("1251700000000000000000b1");
const billingServiceId: ObjectID = new ObjectID("1251700000000000000000b2");

const DASHBOARD: string = "https://oneuptime.example.com/dashboard";

const now: number = Date.now();

const retentionDate: string = OneUptimeDate.toClickhouseDateTime(
  OneUptimeDate.addRemoveDays(new Date(), 30),
).substring(0, 10);

// An exception group, as TelemetryException keeps it in Postgres.
interface GroupFixture {
  id: string;
  projectId: ObjectID;
  fingerprint: string;
  exceptionType: string;
  message: string;
  stackTrace: string;
  serviceId: ObjectID;
  // First seen this many minutes ago.
  firstSeenMinutesAgo: number;
  // The exception it was merged into, by id: its fingerprint is a former one.
  mergedInto?: string | undefined;
}

const TIMEOUT_ID: string = "12517000-0000-4000-8000-000000000001";
const TYPE_ERROR_ID: string = "12517000-0000-4000-8000-000000000002";
const DECLINED_ID: string = "12517000-0000-4000-8000-000000000003";
const RESOLVED_ID: string = "12517000-0000-4000-8000-000000000004";

let groups: Array<GroupFixture> = [];

function defaultGroups(): Array<GroupFixture> {
  return [
    {
      id: TIMEOUT_ID,
      projectId,
      fingerprint: "fp-timeout",
      exceptionType: "TimeoutError",
      message: "upstream timed out after 30000ms",
      stackTrace:
        "TimeoutError: upstream timed out after 30000ms\n    at fetchCart (/app/src/http.js:10:3)",
      serviceId: checkoutServiceId,
      firstSeenMinutesAgo: 60 * 24,
    },
    // A former fingerprint of the timeout, merged into it.
    {
      id: "12517000-0000-4000-8000-000000000005",
      projectId,
      fingerprint: "fp-timeout-v1",
      exceptionType: "TimeoutError",
      message: "upstream timed out",
      stackTrace: "",
      serviceId: checkoutServiceId,
      firstSeenMinutesAgo: 60 * 48,
      mergedInto: TIMEOUT_ID,
    },
    {
      id: TYPE_ERROR_ID,
      projectId,
      fingerprint: "fp-type-error",
      exceptionType: "TypeError",
      message: "Cannot read properties of undefined (reading 'id')",
      stackTrace:
        "TypeError: Cannot read properties of undefined (reading 'id')\n    at Cart.total (/app/src/cart.js:42:17)",
      serviceId: checkoutServiceId,
      // New in the window.
      firstSeenMinutesAgo: 7,
    },
    {
      id: DECLINED_ID,
      projectId,
      fingerprint: "fp-declined",
      exceptionType: "PaymentDeclined",
      message: "card declined",
      stackTrace: "PaymentDeclined: card declined",
      serviceId: billingServiceId,
      firstSeenMinutesAgo: 60 * 24 * 3,
    },
    {
      id: RESOLVED_ID,
      projectId,
      fingerprint: "fp-resolved",
      exceptionType: "RangeError",
      message: "resolved, and still sending",
      stackTrace: "",
      serviceId: checkoutServiceId,
      firstSeenMinutesAgo: 60 * 24,
    },
    // Another project's exception, with the same fingerprint as the timeout.
    {
      id: "12517000-0000-4000-8000-000000000009",
      projectId: otherProjectId,
      fingerprint: "fp-timeout",
      exceptionType: "OtherProjectError",
      message: "another project's",
      stackTrace: "",
      serviceId: checkoutServiceId,
      firstSeenMinutesAgo: 3,
    },
  ];
}

interface OccurrenceFixture {
  projectId?: ObjectID;
  serviceId?: ObjectID;
  environment: string;
  fingerprint: string;
  minutesAgo: number;
  entityKeys?: Array<string>;
  // The occurrence it repeats: a second crash reporter's report of a crash.
  duplicateOf?: string;
}

function times(
  count: number,
  fixture: OccurrenceFixture,
): Array<OccurrenceFixture> {
  return Array.from({ length: count }, (): OccurrenceFixture => {
    return { ...fixture };
  });
}

const occurrences: Array<OccurrenceFixture> = [
  // The timeout: 4 in the window, 1 long before it.
  ...times(4, {
    environment: "production",
    fingerprint: "fp-timeout",
    minutesAgo: 2,
    entityKeys: ["host:checkout-2"],
  }),
  {
    environment: "production",
    fingerprint: "fp-timeout",
    minutesAgo: 180,
    entityKeys: ["host:checkout-2"],
  },
  // ...and 2 under its former fingerprint, which count for it.
  ...times(2, {
    environment: "production",
    fingerprint: "fp-timeout-v1",
    minutesAgo: 3,
    entityKeys: ["host:checkout-2"],
  }),

  // The TypeError: 2 in production, then the newest in staging.
  ...times(2, {
    environment: "production",
    fingerprint: "fp-type-error",
    minutesAgo: 5,
    entityKeys: ["host:checkout-1"],
  }),
  {
    environment: "staging",
    fingerprint: "fp-type-error",
    minutesAgo: 1,
    entityKeys: ["host:checkout-1"],
  },
  // Two repeats of a crash, newer still: counted nowhere.
  ...times(2, {
    environment: "qa",
    fingerprint: "fp-type-error",
    minutesAgo: 0.5,
    entityKeys: ["host:checkout-1"],
    duplicateOf: "an-original-occurrence",
  }),

  // Billing's, fewer.
  ...times(2, {
    serviceId: billingServiceId,
    environment: "production",
    fingerprint: "fp-declined",
    minutesAgo: 4,
  }),

  // A resolved exception, still sending: the monitor leaves it out.
  ...times(9, {
    environment: "production",
    fingerprint: "fp-resolved",
    minutesAgo: 2,
  }),

  // Another project's, with the timeout's fingerprint.
  ...times(10, {
    projectId: otherProjectId,
    environment: "production",
    fingerprint: "fp-timeout",
    minutesAgo: 2,
  }),
];

function occurrenceRow(fixture: OccurrenceFixture, index: number): JSONObject {
  const time: Date = new Date(
    now - fixture.minutesAgo * 60 * 1000 - (index % 10) * 100,
  );

  return {
    _id: ObjectID.generateTimeOrdered().toString(),
    createdAt: OneUptimeDate.toClickhouseDateTime(new Date()),
    projectId: (fixture.projectId || projectId).toString(),
    primaryEntityId: (fixture.serviceId || checkoutServiceId).toString(),
    primaryEntityType: "Service",
    time: OneUptimeDate.toClickhouseDateTime64(time),
    timeUnixNano: String(time.getTime() * 1000000),
    exceptionType: "Error",
    stackTrace: "",
    message: "",
    spanStatusCode: 2,
    escaped: false,
    traceId: "",
    spanId: "",
    fingerprint: fixture.fingerprint,
    spanName: "",
    release: "",
    parsedFrames: "",
    attributes: {},
    attributeKeys: [],
    entityKeys: fixture.entityKeys || [],
    duplicateOf: fixture.duplicateOf || "",
    environment: fixture.environment,
    retentionDate: retentionDate,
  };
}

function toModel(group: GroupFixture): TelemetryException {
  const model: TelemetryException = new TelemetryException();
  model._id = group.id;
  model.projectId = group.projectId;
  model.fingerprint = group.fingerprint;
  model.exceptionType = group.exceptionType;
  model.message = group.message;
  model.stackTrace = group.stackTrace;
  model.primaryEntityId = group.serviceId;
  model.primaryEntityType = ServiceType.OpenTelemetry;
  return model;
}

function sameProject(group: GroupFixture, id: unknown): boolean {
  return group.projectId.toString() === String(id);
}

// The values of an Includes or a QueryHelper.any.
function valuesOf(operator: unknown): Array<string> {
  if (operator instanceof Includes) {
    return (operator.values as Array<unknown>).map(String);
  }

  const values: unknown = Object.values(
    (operator as { objectLiteralParameters?: Record<string, unknown> })
      .objectLiteralParameters || {},
  )[0];

  return Array.isArray(values) ? values.map(String) : [];
}

// The exception groups, read as TelemetryExceptionService reads them.
function keepGroupsInMemory(): void {
  groupFind.mockImplementation((async (data: {
    query: Record<string, unknown>;
    limit: number;
  }): Promise<Array<TelemetryException>> => {
    const query: Record<string, unknown> = data.query;
    let found: Array<GroupFixture> = groups.filter(
      (group: GroupFixture): boolean => {
        return sameProject(group, query["projectId"]) && !group.mergedInto;
      },
    );

    if (query["_id"]) {
      const ids: Array<string> = valuesOf(query["_id"]);
      found = found.filter((group: GroupFixture): boolean => {
        return ids.includes(group.id);
      });
    }

    if (query["fingerprint"]) {
      const fingerprints: Array<string> = valuesOf(query["fingerprint"]);
      found = found.filter((group: GroupFixture): boolean => {
        return fingerprints.includes(group.fingerprint);
      });
    }

    if (query["firstSeenAt"]) {
      const [start, end] = Object.values(
        (
          query["firstSeenAt"] as {
            objectLiteralParameters: Record<string, Date>;
          }
        ).objectLiteralParameters,
      ) as [Date, Date];

      found = found.filter((group: GroupFixture): boolean => {
        const firstSeen: number = now - group.firstSeenMinutesAgo * 60000;
        return firstSeen >= start.getTime() && firstSeen <= end.getTime();
      });
    }

    if (query["regressedAt"]) {
      found = [];
    }

    return found.slice(0, data.limit).map(toModel);
  }) as never);

  groupsByFingerprint.mockImplementation((async (data: {
    projectId: ObjectID;
    fingerprints: Array<string>;
  }): Promise<Map<string, Array<TelemetryException>>> => {
    const found: Map<string, Array<TelemetryException>> = new Map();

    for (const fingerprint of data.fingerprints) {
      const own: GroupFixture | undefined = groups.find(
        (group: GroupFixture): boolean => {
          return (
            sameProject(group, data.projectId) &&
            group.fingerprint === fingerprint
          );
        },
      );
      const counted: GroupFixture | undefined = own?.mergedInto
        ? groups.find((group: GroupFixture): boolean => {
            return group.id === own.mergedInto;
          })
        : own;

      if (counted) {
        found.set(fingerprint, [toModel(counted)]);
      }
    }

    return found;
  }) as never);

  groupFingerprints.mockImplementation((async (data: {
    projectId: ObjectID;
    exceptions: Array<{ id: ObjectID | string; fingerprint: string }>;
  }): Promise<Map<string, Array<string>>> => {
    const found: Map<string, Array<string>> = new Map();

    for (const exception of data.exceptions) {
      const id: string = exception.id.toString().toLowerCase();

      found.set(id, [
        exception.fingerprint,
        ...groups
          .filter((group: GroupFixture): boolean => {
            return (
              sameProject(group, data.projectId) && group.mergedInto === id
            );
          })
          .map((group: GroupFixture): string => {
            return group.fingerprint;
          }),
      ]);
    }

    return found;
  }) as never);
}

async function createTable(
  client: ClickhouseClient,
  clickhouse: ClickhouseDatabase,
): Promise<void> {
  const model: AnalyticsBaseModel = new ExceptionInstance();
  const generator: StatementGenerator<AnalyticsBaseModel> =
    new StatementGenerator<AnalyticsBaseModel>({
      modelType: ExceptionInstance as unknown as { new (): AnalyticsBaseModel },
      database: clickhouse,
    });

  const columns: Statement = generator.toColumnsCreateStatement(
    model.tableColumns,
  );

  await client.command({
    query: `CREATE TABLE ${database}.${model.tableName} (${columns.query}) ENGINE = MergeTree PARTITION BY (${model.partitionKey}) ORDER BY (${model.sortKeys.join(", ")})`,
    query_params: columns.query_params,
  });
}

interface ServiceConnection {
  database: ClickhouseDatabase;
  databaseClient: ClickhouseClient | null;
  ingestDatabase: ClickhouseDatabase;
  ingestDatabaseClient: ClickhouseClient | null;
}

function criteria(checkOns: Array<CheckOn>): MonitorCriteriaInstance {
  const instance: MonitorCriteriaInstance = new MonitorCriteriaInstance();
  instance.data = {
    ...instance.data!,
    filters: checkOns.map((checkOn: CheckOn) => {
      return { checkOn, filterType: FilterType.GreaterThan, value: 0 };
    }),
  };
  return instance;
}

interface Check {
  answer: ExceptionMonitorResponse;
  criteriaInstance: MonitorCriteriaInstance;
}

// One check of an Exceptions monitor, by the worker's own function.
async function check(
  checkOns: Array<CheckOn>,
  config: Partial<MonitorStepExceptionMonitor> = {},
): Promise<Check> {
  const step: MonitorStep = MonitorStep.getDefaultMonitorStep({
    monitorType: MonitorType.Exceptions,
    monitorName: "Checkout",
    onlineMonitorStatusId: ObjectID.generate(),
    offlineMonitorStatusId: ObjectID.generate(),
    defaultIncidentSeverityId: ObjectID.generate(),
    defaultAlertSeverityId: ObjectID.generate(),
  });
  const instance: MonitorCriteriaInstance = criteria(checkOns);
  const monitorCriteria: MonitorCriteria = new MonitorCriteria();
  monitorCriteria.data = { monitorCriteriaInstanceArray: [instance] };
  step.setMonitorCriteria(monitorCriteria);
  step.setExceptionMonitor({
    ...MonitorStepExceptionMonitorUtil.getDefault(),
    lastXSecondsOfExceptions: 600,
    ...config,
  });

  return {
    answer: await monitorException({
      monitorStep: step,
      monitorId: ObjectID.generate(),
      projectId: projectId,
    }),
    criteriaInstance: instance,
  };
}

// The exceptions an incident of the check says, as {{exceptions}} has them.
async function listed(of: Check): Promise<Array<JSONObject>> {
  return await ExceptionMonitorTemplateExceptions.read({
    dataToProcess: of.answer,
    criteriaInstance: of.criteriaInstance,
    templates: ["{{#each exceptions}}{{type}}{{/each}}"],
  });
}

function summary(
  exceptions: Array<JSONObject>,
): Array<[unknown, unknown, unknown]> {
  return exceptions.map(
    (exception: JSONObject): [unknown, unknown, unknown] => {
      return [
        exception["type"],
        exception["occurrenceCount"],
        exception["environment"],
      ];
    },
  );
}

integration(
  "An Exceptions monitor's incident names its exceptions, against ClickHouse",
  () => {
    let clickhouse: ClickhouseDatabase;
    let client: ClickhouseClient;
    let original: ServiceConnection | undefined;

    beforeAll(async (): Promise<void> => {
      const url: globalThis.URL = new globalThis.URL(endpoint!);

      if (!["localhost", "127.0.0.1", "[::1]"].includes(url.hostname)) {
        throw new Error(
          "TEST_CLICKHOUSE_URL must point at a local, disposable ClickHouse server.",
        );
      }

      const options: ClickHouseClientConfigOptions = {
        url: `${url.protocol}//${url.host}`,
        username: decodeURIComponent(url.username) || "default",
        password: decodeURIComponent(url.password),
        database: database,
        request_timeout: 60000,
      };

      clickhouse = new ClickhouseDatabase(options);
      client = await clickhouse.connect(options);

      await createTable(client, clickhouse);

      original = {
        database: ExceptionInstanceService.database,
        databaseClient: ExceptionInstanceService.databaseClient,
        ingestDatabase: ExceptionInstanceService.ingestDatabase,
        ingestDatabaseClient: ExceptionInstanceService.ingestDatabaseClient,
      };

      ExceptionInstanceService.database = clickhouse;
      ExceptionInstanceService.databaseClient = client;
      ExceptionInstanceService.ingestDatabase = clickhouse;
      ExceptionInstanceService.ingestDatabaseClient = client;

      await ExceptionInstanceService.insertJsonRows(
        occurrences.map(occurrenceRow),
        { clickhouseSettings: { wait_for_async_insert: 1 } },
      );
    });

    afterAll(async (): Promise<void> => {
      if (original) {
        Object.assign(ExceptionInstanceService, original);
      }

      if (client) {
        await client.command({ query: `DROP DATABASE IF EXISTS ${database}` });
      }

      if (clickhouse) {
        await clickhouse.disconnect();
      }
    });

    beforeEach(() => {
      groups = defaultGroups();
      resolvedFingerprints.mockReset().mockResolvedValue(["fp-resolved"]);
      groupCount.mockReset().mockResolvedValue(new PositiveNumber(1));
      groupFind.mockReset();
      groupsByFingerprint.mockReset();
      groupFingerprints.mockReset();
      keepGroupsInMemory();
      serviceNames.mockReset().mockResolvedValue(
        new Map([
          [checkoutServiceId.toString(), "checkout-api"],
          [billingServiceId.toString(), "billing-worker"],
        ]),
      );
      jest
        .spyOn(DatabaseConfig, "getDashboardUrl")
        .mockResolvedValue(URL.fromString(DASHBOARD));
      (logger.error as jest.Mock).mockReset();
    });

    test("a count lists the exceptions it counted, the most first, each counted as the monitor counted it", async () => {
      const counted: Check = await check([CheckOn.ExceptionCount]);

      /*
       * The timeout's 4 and its former fingerprint's 2, the TypeError's 3
       * originals and billing's 2: not the hour-old one, the repeats, the
       * resolved exception's or the other project's.
       */
      expect(counted.answer.exceptionCount).toBe(11);
      expect(summary(await listed(counted))).toEqual([
        ["TimeoutError", 6, "production"],
        // Its newest original was in staging; the newer repeats are not.
        ["TypeError", 3, "staging"],
        ["PaymentDeclined", 2, "production"],
      ]);
    });

    test("New Exceptions lists the one first seen in the window, with its occurrences in it", async () => {
      const judged: Check = await check([CheckOn.NewExceptionCount]);

      expect(judged.answer.newExceptionCount).toBe(1);
      expect(summary(await listed(judged))).toEqual([
        ["TypeError", 3, "staging"],
      ]);
    });

    test("with an entity filter, only the new exceptions of the window's occurrences from those entities", async () => {
      // The timeout is new too, but its occurrences are from another host.
      groups = groups.map((group: GroupFixture): GroupFixture => {
        return group.id === TIMEOUT_ID
          ? { ...group, firstSeenMinutesAgo: 2 }
          : group;
      });

      expect(
        summary(await listed(await check([CheckOn.NewExceptionCount]))),
      ).toEqual([
        ["TimeoutError", 6, "production"],
        ["TypeError", 3, "staging"],
      ]);

      expect(
        summary(
          await listed(
            await check([CheckOn.NewExceptionCount], {
              entityKeys: ["host:checkout-1"],
            }),
          ),
        ),
      ).toEqual([["TypeError", 3, "staging"]]);
    });

    test("the monitor's filters narrow the counts: one environment, one service", async () => {
      expect(
        summary(
          await listed(
            await check([CheckOn.ExceptionCount], {
              environments: ["production"],
            }),
          ),
        ),
      ).toEqual([
        ["TimeoutError", 6, "production"],
        // A tie, always in the same order: by fingerprint.
        ["PaymentDeclined", 2, "production"],
        ["TypeError", 2, "production"],
      ]);

      expect(
        summary(
          await listed(
            await check([CheckOn.ExceptionCount], {
              telemetryServiceIds: [billingServiceId],
            }),
          ),
        ),
      ).toEqual([["PaymentDeclined", 2, "production"]]);
    });

    test("an incident's words, from the check to its title and description", async () => {
      const counted: Check = await check([CheckOn.ExceptionCount]);
      const exceptions: Array<JSONObject> =
        await ExceptionMonitorTemplateExceptions.read({
          dataToProcess: counted.answer,
          criteriaInstance: counted.criteriaInstance,
          templates: ["{{exceptions[0].message}}"],
        });

      const words: MonitorRecordTextResult = MonitorRecordText.render({
        titleTemplate:
          "{{exceptions[0].type}} in {{exceptions[0].serviceName}}: {{exceptions[0].message}}",
        descriptionTemplate:
          "{{exceptionCount}} exceptions.\n{{#each exceptions}}\n- {{occurrenceCount}}× **{{type}}** in {{serviceName}} ({{environment}}): {{message}} [Open]({{url}})\n{{/each}}",
        monitorType: MonitorType.Exceptions,
        storageMap: MonitorTemplateUtil.buildTemplateStorageMap({
          monitorType: MonitorType.Exceptions,
          dataToProcess: counted.answer,
          exceptions,
        }),
      });

      expect(words.title).toBe(
        "TimeoutError in checkout-api: upstream timed out after 30000ms",
      );
      expect(FeedMarkdown.withoutInvisibleBreaks(words.description)).toBe(
        [
          "11 exceptions.",
          "",
          `- 6× **TimeoutError** in checkout-api (production): upstream timed out after 30000ms [Open](${DASHBOARD}/${projectId.toString()}/exceptions/${TIMEOUT_ID})`,
          "",
          `- 3× **TypeError** in checkout-api (staging): Cannot read properties of undefined (reading 'id') [Open](${DASHBOARD}/${projectId.toString()}/exceptions/${TYPE_ERROR_ID})`,
          "",
          `- 2× **PaymentDeclined** in billing-worker (production): card declined [Open](${DASHBOARD}/${projectId.toString()}/exceptions/${DECLINED_ID})`,
          "",
        ].join("\n"),
      );
      expect(logger.error).not.toHaveBeenCalled();
    });

    test("no exception in the window lists none, and an incident still renders", async () => {
      const quiet: Check = await check([CheckOn.ExceptionCount], {
        telemetryServiceIds: [ObjectID.generate()],
      });

      expect(quiet.answer.exceptionCount).toBe(0);
      expect(await listed(quiet)).toEqual([]);
    });
  },
);

describe("Exceptions monitor template exceptions ClickHouse suite wiring", () => {
  test("runs whenever the suite is under CI", () => {
    if (process.env["GITHUB_ACTIONS"] === "true") {
      expect(endpoint).toBeTruthy();
    }
  });
});
