import DataSecurityRunner, {
  buildAutomaticAiProjectsStatement,
  buildDataSecurityConnectionsStatement,
  buildDiscoveryProjectsStatement,
  buildEvaluationProjectsStatement,
  buildPostureChangesStatement,
  buildTelemetryScanProjectsStatement,
  CONFIGURATION_READ_INTERVAL_IN_HOURS,
  countRequests,
  CountedTransport,
  DATA_SECURITY_CONNECTIONS_PAGE_SIZE,
  DATA_SECURITY_TURN_TIME_LIMIT_IN_MS,
  DISCOVERY_PROJECTS_PAGE_SIZE,
  getConnectionDataSecurityLevel,
  getFingerprintKey,
  LAST_CONFIGURATION_READS_STATEMENT,
  MAX_CHANGED_ACCOUNTS_READ,
  POSTURE_CHANGING_OPERATIONS,
  ProjectsPage,
  ProjectsStatement,
  TELEMETRY_SCAN_SEEN_WITHIN_IN_MINUTES,
} from "../../../../Server/Utils/DataSecurity/DataSecurityRunner";
import { DECLARED_STORE_DISCOVERED_FROM } from "../../../../Server/Utils/DataSecurity/DataStoreSources";
import EntityType from "../../../../Types/Telemetry/EntityType";
import * as AwsReader from "../../../../Server/Utils/DataSecurity/Cloud/Aws/AwsDataSecurityReader";
import * as AzureReader from "../../../../Server/Utils/DataSecurity/Cloud/Azure/AzureDataSecurityReader";
import * as GcpReader from "../../../../Server/Utils/DataSecurity/Cloud/Gcp/GcpDataSecurityReader";
import {
  CloudDataSecurityReadResult,
  ObjectStoreReader,
} from "../../../../Server/Utils/DataSecurity/Cloud/DataSecurityCloudTypes";
import * as DatabaseSampler from "../../../../Server/Utils/DataSecurity/Content/DatabaseSampler";
import * as DatabaseConnectionGuard from "../../../../Server/Utils/DataObservability/DatabaseConnectionGuard";
import * as ObjectStoreSampler from "../../../../Server/Utils/DataSecurity/Content/ObjectStoreSampler";
import * as SearchStoreSampler from "../../../../Server/Utils/DataSecurity/Content/SearchStoreSampler";
import { SearchSamplerContext } from "../../../../Server/Utils/DataSecurity/Content/SearchStoreSampler";
import { DataStorePostureReadFrom } from "../../../../Types/DataSecurity/DataStorePosture";
import DataSecurityDiscovery from "../../../../Server/Utils/DataSecurity/DataSecurityDiscovery";
import { DataSecurityConnectionRead } from "../../../../Server/Utils/DataSecurity/DataSecurityJobs";
import DataSecurityFindingWriter, {
  CustomDataTypeSummary,
  DataSecurityScanKind,
  DataSecurityScanStatus,
} from "../../../../Server/Utils/DataSecurity/DataSecurityFindingWriter";
import {
  ContentScanOptions,
  ContentScanResult,
  DataStoreLocationKind,
  emptyContentScanResult,
} from "../../../../Server/Utils/DataSecurity/DataSecurityScanTypes";
import * as TelemetryDataScanner from "../../../../Server/Utils/DataSecurity/Telemetry/TelemetryDataScanner";
import {
  CLAIM_DUE_DATA_STORES_FOR_WORKERS_STATEMENT,
  DATA_STORE_SCANNABLE_BY_WORKERS_STATEMENT,
  DATA_SECURITY_WORKER_CLAIM_IN_HOURS,
} from "../../../../Server/Utils/DataSecurity/DataSecurityWorkerClaim";
import {
  getTelemetryProjectScannableSql,
  MAX_TELEMETRY_STORES_NOT_SCANNED,
  PROJECT_TELEMETRY_SCANNABLE_STATEMENT,
  TELEMETRY_STORES_NOT_SCANNED_STATEMENT,
} from "../../../../Server/Utils/DataSecurity/DataSecurityTelemetryScanRule";
import { SubscriptionStatusUtil } from "../../../../Types/Billing/SubscriptionStatus";
import * as TelemetryScrubCoverage from "../../../../Server/Utils/DataSecurity/Telemetry/TelemetryScrubCoverage";
import {
  CONTENT_SCAN_MODEL_TIME_IN_MS,
  TELEMETRY_SCAN_MODEL_TIME_IN_MS,
  TELEMETRY_STORE_MODEL_TIME_IN_MS,
} from "../../../../Server/Utils/DataSecurity/Model/ModelBudget";
import ChangeEventService from "../../../../Server/Services/ChangeEventService";
import {
  EncryptionSecret,
  IsBillingEnabled,
} from "../../../../Server/EnvironmentConfig";
import { deriveFingerprintKey } from "../../../../Server/Utils/DataSecurity/Fingerprint";
import CloudConnectionService from "../../../../Server/Services/CloudConnectionService";
import DataSecurityCustomDataTypeService from "../../../../Server/Services/DataSecurityCustomDataTypeService";
import DataSecurityScanService from "../../../../Server/Services/DataSecurityScanService";
import DataSecuritySettingService from "../../../../Server/Services/DataSecuritySettingService";
import DataStoreFindingService from "../../../../Server/Services/DataStoreFindingService";
import DataStoreService from "../../../../Server/Services/DataStoreService";
import CreateBy from "../../../../Server/Types/Database/CreateBy";
import {
  CloudConnectionSettings,
  CloudConnectorTransport,
} from "../../../../Server/Utils/CloudConnection/CloudConnectorTypes";
import DataSourceHttpFetch, {
  DataSourceHttpResponse,
} from "../../../../Server/Utils/DataSource/HttpFetch";
import { Statement } from "../../../../Server/Utils/AnalyticsDatabase/Statement";
import CloudAccountService from "../../../../Server/Services/CloudAccountService";
import CloudAccount from "../../../../Models/DatabaseModels/CloudAccount";
import AnalyticsTableName from "../../../../Types/AnalyticsDatabase/AnalyticsTableName";
import {
  ChangeEventAttribute,
  ChangeEventSource,
  ChangeEventStatus,
} from "../../../../Utils/Telemetry/ChangeEventFields";
import logger from "../../../../Server/Utils/Logger";
import CloudConnection from "../../../../Models/DatabaseModels/CloudConnection";
import DataSecurityCustomDataType from "../../../../Models/DatabaseModels/DataSecurityCustomDataType";
import DataSecurityScan from "../../../../Models/DatabaseModels/DataSecurityScan";
import DataSecuritySetting from "../../../../Models/DatabaseModels/DataSecuritySetting";
import DataStore from "../../../../Models/DatabaseModels/DataStore";
import DataStoreFinding from "../../../../Models/DatabaseModels/DataStoreFinding";
import { CloudProvider } from "../../../../Types/Cloud/CloudPlatform";
import {
  CLOUD_CONNECTION_DATA_SECURITY_LEVELS,
  CloudConnectionAuthMethod,
} from "../../../../Types/CloudConnection/CloudConnectionCatalog";
import { CloudConnectionSetupScope } from "../../../../Types/CloudConnection/CloudConnectionSetupCommands";
import LIMIT_MAX from "../../../../Types/Database/LimitMax";
import OneUptimeDate from "../../../../Types/Date";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import DataCategory from "../../../../Types/DataSecurity/DataCategory";
import DataConfidence from "../../../../Types/DataSecurity/DataConfidence";
import DataSensitivity from "../../../../Types/DataSecurity/DataSensitivity";
import {
  DATA_STORE_KINDS,
  DataStoreKind,
  DataStoreProvider,
  TELEMETRY_DATA_STORE_KINDS,
  WORKER_CLAIMED_DATA_STORE_KINDS,
} from "../../../../Types/DataSecurity/DataStoreKind";
import { customDataTypeId } from "../../../../Utils/DataSecurity/CustomDataTypeDetector";
import { FieldClassification } from "../../../../Utils/DataSecurity/FieldClassifier";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

/*
 * The work behind each Data Security job (DataSecurityRunner): which
 * stores are due and claimed, each scan's limits and custom types from
 * the project's setting, what a cloud connection's own setting allows to
 * be read - its configuration, its content on top, or nothing - a storage
 * account's containers merged into one scan, and each project's telemetry
 * turned into stores of their own. The cloud readers, samplers, Postgres
 * and ClickHouse are stood in for; the runner's own decisions run as they
 * are.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const STORE_ID: ObjectID = new ObjectID("22222222-2222-4222-8222-222222222222");
const CONNECTION_ID: ObjectID = new ObjectID(
  "44444444-4444-4444-8444-444444444444",
);
const NOW: Date = new Date("2026-10-27T12:00:00.000Z");
const HOUR_IN_MS: number = 60 * 60 * 1000;

interface RawOperator {
  objectLiteralParameters: Record<string, unknown>;
  getSql: (alias: string) => string;
}

let setting: DataSecuritySetting;
let customRows: Array<DataSecurityCustomDataType>;
let storeRow: DataStore | null;
let connectionRow: CloudConnection | null;
let accountRows: Array<{ accountId: string }>;
let settingsSpy: jest.SpyInstance;
let recordScanSpy: jest.SpyInstance;
let recordFailedSpy: jest.SpyInstance;
let sampleSpy: jest.SpyInstance;
let sampleDatabaseSpy: jest.SpyInstance;
let awsReaderSpy: jest.SpyInstance;
let gcsReaderSpy: jest.SpyInstance;
let azureReaderSpy: jest.SpyInstance;
let containersSpy: jest.SpyInstance;
let querySpy: jest.Mock;
let errorSpy: jest.SpyInstance;
// What the workers' rule answers for the store a scan was handed.
let scannableRows: Array<JSONObject>;
// Answers for the rule's next questions, in turn, before scannableRows.
let scannableAnswers: Array<Array<JSONObject>>;
// What the workers' claim hands out.
let claimRows: Array<JSONObject>;
// Whether the project's telemetry may be read: a row when it may.
let projectTelemetryRows: () => Array<JSONObject>;
// The project's telemetry stores whose content scanning is off, each time asked.
let telemetryOffRows: () => Array<JSONObject>;

const SETTINGS: CloudConnectionSettings = {
  provider: CloudProvider.AWS,
  projectId: PROJECT_ID.toString(),
  config: {},
  secrets: {},
};

function readerNamed(description: string): ObjectStoreReader {
  return {
    description,
    listObjects: async () => {
      return { objects: [] };
    },
    readObjectStart: async () => {
      return new Uint8Array();
    },
  };
}

function classification(
  dataTypeId: string,
  confidence: DataConfidence = DataConfidence.High,
): FieldClassification {
  return {
    dataTypeId,
    matchCount: 3,
    testValueCount: 0,
    confidence,
    maskedSamples: [],
    distinctValues: 3,
    distinctValuesCapped: false,
    matchRatio: 1,
    valueCount: 3,
    valuesWithMatch: 3,
    isFreeText: false,
    nameHinted: false,
    foundByName: false,
  };
}

beforeEach(() => {
  setting = new DataSecuritySetting();
  setting.projectId = PROJECT_ID;
  customRows = [];
  storeRow = null;
  connectionRow = null;
  accountRows = [];

  jest.spyOn(OneUptimeDate, "getCurrentDate").mockImplementation(() => {
    return new Date(NOW.getTime());
  });
  jest
    .spyOn(DataSecuritySettingService, "getOrCreateForProject")
    .mockImplementation(async () => {
      return setting;
    });
  jest
    .spyOn(DataSecurityCustomDataTypeService, "findBy")
    .mockImplementation((async () => {
      return customRows;
    }) as never);
  jest.spyOn(DataStoreService, "findOneBy").mockImplementation((async () => {
    return storeRow;
  }) as never);
  jest
    .spyOn(CloudConnectionService, "findOneBy")
    .mockImplementation((async () => {
      return connectionRow;
    }) as never);
  settingsSpy = jest
    .spyOn(CloudConnectionService, "getConnectorSettings")
    .mockResolvedValue(SETTINGS);
  scannableRows = [{ _id: STORE_ID.toString() }];
  scannableAnswers = [];
  claimRows = [];
  projectTelemetryRows = (): Array<JSONObject> => {
    return [{ _id: PROJECT_ID.toString() }];
  };
  telemetryOffRows = (): Array<JSONObject> => {
    return [];
  };
  // Each statement answers what its test set; anything else is an account read.
  querySpy = jest.fn(async (sql: string) => {
    if (sql === DATA_STORE_SCANNABLE_BY_WORKERS_STATEMENT) {
      return scannableAnswers.shift() || scannableRows;
    }

    if (sql === CLAIM_DUE_DATA_STORES_FOR_WORKERS_STATEMENT) {
      return claimRows;
    }

    if (sql === PROJECT_TELEMETRY_SCANNABLE_STATEMENT) {
      return projectTelemetryRows();
    }

    if (sql === TELEMETRY_STORES_NOT_SCANNED_STATEMENT) {
      return telemetryOffRows();
    }

    return accountRows;
  });
  jest.spyOn(DataStoreService, "getRepository").mockReturnValue({
    manager: { query: querySpy },
  } as never);

  recordScanSpy = jest
    .spyOn(DataSecurityFindingWriter, "recordContentScan")
    .mockResolvedValue({ scanId: ObjectID.generate(), findingsWritten: 0 });
  recordFailedSpy = jest
    .spyOn(DataSecurityFindingWriter, "recordFailedScan")
    .mockResolvedValue(undefined);
  sampleSpy = jest
    .spyOn(ObjectStoreSampler, "sampleObjectStore")
    .mockImplementation(async () => {
      return emptyContentScanResult();
    });
  // It resolves the host, which these made-up addresses do not.
  jest
    .spyOn(DatabaseConnectionGuard, "assertDatabaseConnectionAllowed")
    .mockResolvedValue(undefined);
  sampleDatabaseSpy = jest
    .spyOn(DatabaseSampler, "sampleDatabase")
    .mockImplementation(async () => {
      return emptyContentScanResult();
    });
  awsReaderSpy = jest
    .spyOn(AwsReader, "createAwsObjectStoreReader")
    .mockImplementation(() => {
      return readerNamed("s3://bucket");
    });
  gcsReaderSpy = jest
    .spyOn(GcpReader, "createGcsObjectStoreReader")
    .mockImplementation(() => {
      return readerNamed("gs://bucket");
    });
  azureReaderSpy = jest
    .spyOn(AzureReader, "createAzureBlobObjectStoreReader")
    .mockImplementation(
      (
        _settings: CloudConnectionSettings,
        options: { containerName: string },
      ) => {
        return readerNamed(`azure://${options.containerName}`);
      },
    );
  containersSpy = jest
    .spyOn(AzureReader, "listAzureBlobContainers")
    .mockResolvedValue([]);
  errorSpy = jest.spyOn(logger, "error").mockImplementation(() => {
    return undefined as never;
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

function storeOf(data: {
  kind: DataStoreKind;
  name?: string | undefined;
  isContentScanEnabled?: boolean | undefined;
  cloudConnectionId?: ObjectID | undefined;
  connectionString?: string | undefined;
  scanProbeId?: ObjectID | undefined;
  providerResourceId?: string | undefined;
}): DataStore {
  const store: DataStore = new DataStore(STORE_ID);
  store.kind = data.kind;
  store.name = data.name || "customer-exports";
  store.region = "eu-west-1";
  store.cloudAccountNumber = "123456789012";
  store.isContentScanEnabled =
    data.isContentScanEnabled === undefined ? true : data.isContentScanEnabled;

  if (data.cloudConnectionId) {
    store.cloudConnectionId = data.cloudConnectionId;
  }

  if (data.connectionString) {
    store.connectionString = data.connectionString;
  }

  if (data.scanProbeId) {
    store.scanProbeId = data.scanProbeId;
  }

  if (data.providerResourceId) {
    store.providerResourceId = data.providerResourceId;
  }

  storeRow = store;
  return store;
}

function connectionOf(
  level: string | undefined,
  provider: CloudProvider = CloudProvider.AWS,
  isEnabled: boolean = true,
): CloudConnection {
  const connection: CloudConnection = new CloudConnection(CONNECTION_ID);
  connection.projectId = PROJECT_ID;
  connection.provider = provider;
  connection.isEnabled = isEnabled;
  connection.config = level === undefined ? {} : { dataSecurity: level };
  connectionRow = connection;
  return connection;
}

function scanned(): ContentScanResult {
  expect(recordScanSpy).toHaveBeenCalledTimes(1);
  return (recordScanSpy.mock.calls[0]![0] as { result: ContentScanResult })
    .result;
}

function skippedWith(): JSONObject {
  expect(recordScanSpy).not.toHaveBeenCalled();
  expect(recordFailedSpy).toHaveBeenCalledTimes(1);
  return recordFailedSpy.mock.calls[0]![0] as JSONObject;
}

describe("getConnectionDataSecurityLevel", () => {
  test("is off until the connection's setup granted configuration or content reads", () => {
    expect(getConnectionDataSecurityLevel({ dataSecurity: "content" })).toBe(
      "content",
    );
    expect(
      getConnectionDataSecurityLevel({ dataSecurity: "configuration" }),
    ).toBe("configuration");

    for (const config of [
      undefined,
      {},
      { dataSecurity: "off" },
      { dataSecurity: "everything" },
      { dataSecurity: true },
      { dataSecurity: "CONTENT" },
    ]) {
      expect(
        getConnectionDataSecurityLevel(config as JSONObject | undefined),
      ).toBe("off");
    }
  });
});

describe("getFingerprintKey", () => {
  test("is the project's own, stable key: two projects' fingerprints never compare", () => {
    const key: string = getFingerprintKey(PROJECT_ID);

    expect(key).toMatch(/^[0-9a-f]{64}$/);
    expect(getFingerprintKey(new ObjectID(PROJECT_ID.toString()))).toBe(key);
    expect(getFingerprintKey(ObjectID.generate())).not.toBe(key);
  });

  test("is the one derivation every scan uses, a probe's included", () => {
    expect(getFingerprintKey(PROJECT_ID)).toBe(
      deriveFingerprintKey(EncryptionSecret.toString(), PROJECT_ID.toString()),
    );
  });
});

/*
 * The other schedules' projects (#12149): each list built from the work its
 * schedule does, every project on it, a page at a time. They shared one list
 * of every project with anything Data Security might watch - every active
 * tenant - which stopped at 20,000 projects, whichever Postgres returned
 * first. What each statement finds is checked against Postgres in
 * DataSecurityDiscoveryWritesPostgres.
 */
describe("the schedules' own project lists (#12149)", () => {
  const PAGE: ProjectsPage = {
    afterProjectId: PROJECT_ID.toString(),
    limit: 250,
  };
  const BUILDERS: Array<(page: ProjectsPage) => ProjectsStatement> = [
    (page: ProjectsPage): ProjectsStatement => {
      return buildTelemetryScanProjectsStatement({
        ...page,
        seenSince: new Date("2026-12-03T10:50:00.000Z"),
      });
    },
    buildEvaluationProjectsStatement,
    buildAutomaticAiProjectsStatement,
  ];

  // The statement on one line: what it asks, however it is laid out.
  function oneLine(sql: string): string {
    return sql.replace(/\s+/g, " ");
  }

  // Project ids in order, as Postgres pages them.
  function projectIdsOf(count: number): Array<string> {
    return Array.from({ length: count }, (_: unknown, index: number) => {
      return `00000000-0000-4000-8000-${index.toString().padStart(12, "0")}`;
    });
  }

  test("the telemetry scan's: served projects scanning telemetry, with a service or a RUM application seen in the hour it reads", () => {
    const seenSince: Date = new Date("2026-12-03T10:50:00.000Z");
    const statement: ProjectsStatement = buildTelemetryScanProjectsStatement({
      ...PAGE,
      seenSince,
    });
    const sql: string = oneLine(statement.sql);

    // Asked as the scan itself asks: scanning telemetry (on unless set off), and served.
    expect(sql).toContain(
      'LEFT JOIN "DataSecuritySetting" s ON s."projectId" = p."_id" AND s."deletedAt" IS NULL',
    );
    expect(sql).toContain(
      oneLine(getTelemetryProjectScannableSql({ statusesParameter: "$3" })),
    );

    for (const table of ["Service", "RumApplication"]) {
      expect(sql).toContain(
        `EXISTS (SELECT 1 FROM "${table}" WHERE "projectId" = p."_id" AND "deletedAt" IS NULL AND "lastSeenAt" >= $4::timestamptz)`,
      );
    }

    expect(statement.params).toEqual([
      PROJECT_ID.toString(),
      250,
      SubscriptionStatusUtil.getActiveSubscriptionStatuses(),
      seenSince,
    ]);
  });

  test("the evaluation's: projects with a store it evaluates, checks not switched off", () => {
    const statement: ProjectsStatement = buildEvaluationProjectsStatement(PAGE);
    const sql: string = oneLine(statement.sql);

    expect(sql).toContain('p."deletedAt" IS NULL');
    expect(sql).toContain(
      'COALESCE(s."isConfigurationScanEnabled", true) = true',
    );
    expect(sql).toContain(
      'EXISTS ( SELECT 1 FROM "DataStore" WHERE "projectId" = p."_id" AND "deletedAt" IS NULL AND "isArchived" = false )',
    );
    expect(statement.params).toEqual([PROJECT_ID.toString(), 250]);
  });

  test("OneUptime AI's runs': projects with OneUptime AI not turned off and automatic Data Security AI on", () => {
    const statement: ProjectsStatement =
      buildAutomaticAiProjectsStatement(PAGE);
    const sql: string = oneLine(statement.sql);

    expect(sql).toContain('p."deletedAt" IS NULL');
    expect(sql).toContain('COALESCE(p."enableAi", true) = true');
    expect(sql).toContain('p."enableAutomaticDataSecurityAi" = true');
    expect(statement.params).toEqual([PROJECT_ID.toString(), 250]);
  });

  test("each takes the projects after the last one listed, in id order, a page at a time; a page holds at least one, a whole number", () => {
    for (const build of BUILDERS) {
      const sql: string = oneLine(build(PAGE).sql);

      expect(sql).toContain('FROM "Project" p');
      expect(sql).toContain('p."_id" > $1::uuid');
      expect(sql).toContain('ORDER BY p."_id" ASC LIMIT $2');
      expect(build({ ...PAGE, limit: 0 }).params[1]).toBe(1);
      expect(build({ ...PAGE, limit: 12.7 }).params[1]).toBe(12);
    }
  });

  test("the telemetry scan's list asks for the projects seen within TELEMETRY_SCAN_SEEN_WITHIN_IN_MINUTES of now", async () => {
    const now: Date = new Date("2026-12-03T12:00:00.000Z");
    jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(now);
    querySpy.mockResolvedValue([
      { projectId: PROJECT_ID.toString() },
      { projectId: "not-a-project" },
    ] as never);

    expect(
      (await DataSecurityRunner.listTelemetryScanProjectIds()).map(String),
    ).toEqual([PROJECT_ID.toString()]);

    const seenSince: Date = new Date(
      now.getTime() - TELEMETRY_SCAN_SEEN_WITHIN_IN_MINUTES * 60 * 1000,
    );

    expect(TELEMETRY_SCAN_SEEN_WITHIN_IN_MINUTES).toBeGreaterThan(60);
    expect(querySpy).toHaveBeenCalledTimes(1);
    expect(querySpy.mock.calls[0]).toEqual([
      buildTelemetryScanProjectsStatement({
        afterProjectId: "00000000-0000-0000-0000-000000000000",
        limit: DISCOVERY_PROJECTS_PAGE_SIZE,
        seenSince,
      }).sql,
      buildTelemetryScanProjectsStatement({
        afterProjectId: "00000000-0000-0000-0000-000000000000",
        limit: DISCOVERY_PROJECTS_PAGE_SIZE,
        seenSince,
      }).params,
    ]);
  });

  test("each list goes past 20,000 projects: every one of 25,003, a page at a time, each after the last", async () => {
    const all: Array<string> = projectIdsOf(
      DISCOVERY_PROJECTS_PAGE_SIZE * 25 + 3,
    );
    querySpy.mockImplementation((async (
      _sql: string,
      params: Array<unknown>,
    ) => {
      const after: string = params[0] as string;
      const limit: number = params[1] as number;

      return all
        .filter((projectId: string): boolean => {
          return projectId > after;
        })
        .slice(0, limit)
        .map((projectId: string): JSONObject => {
          return { projectId };
        });
    }) as never);

    const lists: Array<[string, () => Promise<Array<ObjectID>>]> = [
      [
        buildTelemetryScanProjectsStatement({ ...PAGE, seenSince: new Date() })
          .sql,
        () => {
          return DataSecurityRunner.listTelemetryScanProjectIds();
        },
      ],
      [
        buildEvaluationProjectsStatement(PAGE).sql,
        () => {
          return DataSecurityRunner.listEvaluationProjectIds();
        },
      ],
      [
        buildAutomaticAiProjectsStatement(PAGE).sql,
        () => {
          return DataSecurityRunner.listAutomaticAiProjectIds();
        },
      ],
    ];

    for (const [sql, list] of lists) {
      querySpy.mockClear();

      expect((await list()).map(String)).toEqual(all);
      expect(querySpy).toHaveBeenCalledTimes(26);
      expect(
        querySpy.mock.calls.every((call: Array<unknown>): boolean => {
          return call[0] === sql;
        }),
      ).toBe(true);
      expect((querySpy.mock.calls[25]![1] as Array<unknown>)[0]).toBe(
        all[DISCOVERY_PROJECTS_PAGE_SIZE * 25 - 1],
      );
    }
  });

  test("a list that cannot be read fails, so the cron's run says so", async () => {
    querySpy.mockRejectedValue(new Error("Postgres went away") as never);

    await expect(DataSecurityRunner.listEvaluationProjectIds()).rejects.toThrow(
      "Postgres went away",
    );
  });
});

/*
 * The projects the quarter-hourly discovery is queued for (#12346): those
 * it has something to do for, every one of them, a page at a time - never
 * every project that sent telemetry yesterday, which the old shared list of
 * every project held (#12149).
 */
describe("buildDiscoveryProjectsStatement", () => {
  // The statement on one line: what it asks, however it is laid out.
  function statementOf(data: { afterProjectId: string; limit: number }): {
    sql: string;
    params: Array<unknown>;
  } {
    const statement: { sql: string; params: Array<unknown> } =
      buildDiscoveryProjectsStatement(data);

    return { ...statement, sql: statement.sql.replace(/\s+/g, " ") };
  }

  test("a project with a store source, a store to keep, or security data to declare; never only telemetry", () => {
    const statement: { sql: string; params: Array<unknown> } = statementOf({
      afterProjectId: PROJECT_ID.toString(),
      limit: 250,
    });

    for (const table of [
      "CloudConnection",
      "DatabaseServer",
      "SecurityEventConnection",
      "SecurityLogSource",
      "SecurityTelemetrySource",
      "DetectionRule",
      "NetworkDevice",
      "InventoryItem",
      "DataStore",
      "CloudResource",
    ]) {
      expect(statement.sql).toContain(
        `SELECT 1 FROM "${table}" WHERE "projectId" = p."_id" AND "deletedAt" IS NULL`,
      );
    }

    // Live services alone are no reason: the telemetry scan makes their stores.
    expect(statement.sql).not.toContain('"Service"');
    expect(statement.sql).toContain('p."deletedAt" IS NULL');
    expect(statement.sql).toContain('p."_id" > $1::uuid');
    expect(statement.sql).toContain('ORDER BY p."_id" ASC');
    expect(statement.sql).toContain("LIMIT $2");
    expect(statement.params[0]).toBe(PROJECT_ID.toString());
    expect(statement.params[1]).toBe(250);
    expect(statement.params[2]).toBe(EntityType.Database);
  });

  test("a store keeps its project listed while a sweep or OneUptime keeps it; a service's telemetry never does", () => {
    const statement: { sql: string; params: Array<unknown> } = statementOf({
      afterProjectId: PROJECT_ID.toString(),
      limit: 10,
    });
    const kinds: Array<string> = statement.params[3] as Array<string>;
    const sources: Array<string> = statement.params[4] as Array<string>;

    expect(statement.sql).toContain(
      `SELECT 1 FROM "DataStore" WHERE "projectId" = p."_id" AND "deletedAt" IS NULL AND "kind" = ANY($4::text[]) AND "isArchived" = false AND "discoveredFrom" = ANY($5::text[])`,
    );

    for (const kind of TELEMETRY_DATA_STORE_KINDS) {
      expect(kinds).not.toContain(kind);
    }

    expect(kinds).toEqual(
      expect.arrayContaining([
        DataStoreKind.AwsS3Bucket,
        DataStoreKind.PostgreSql,
        DataStoreKind.SecurityEvents,
        DataStoreKind.NetworkFlows,
      ]),
    );
    expect(kinds).toHaveLength(
      DATA_STORE_KINDS.length - TELEMETRY_DATA_STORE_KINDS.length,
    );
    // What archives a store: its sweep, or OneUptime, once its data is gone.
    expect([...sources].sort()).toEqual(
      [
        "Cloud inventory",
        "Database product",
        "Service map",
        DECLARED_STORE_DISCOVERED_FROM,
      ].sort(),
    );
  });

  test("a data-store resource of the cloud inventory, or a database on the service map, lists its project; another resource does not", () => {
    const statement: { sql: string; params: Array<unknown> } = statementOf({
      afterProjectId: PROJECT_ID.toString(),
      limit: 10,
    });
    const types: Array<string> = statement.params[5] as Array<string>;

    expect(statement.sql).toContain(
      `SELECT 1 FROM "CloudResource" WHERE "projectId" = p."_id" AND "deletedAt" IS NULL AND "isArchived" = false AND "cloudResourceType" = ANY($6::text[])`,
    );
    expect(statement.sql).toContain(
      `SELECT 1 FROM "InventoryItem" WHERE "projectId" = p."_id" AND "deletedAt" IS NULL AND "entityType" = $3 AND "isArchived" = false`,
    );
    expect(types).toEqual(
      expect.arrayContaining([
        "AWS::S3::Bucket",
        "AWS::RDS::DBInstance",
        "Microsoft.Storage/storageAccounts",
        "gcs_bucket",
      ]),
    );
    expect(types).not.toContain("AWS::EC2::Instance");
    expect(types).not.toContain("AWS::SQS::Queue");
  });

  test("a page holds at least one project, a whole number of them", () => {
    expect(
      buildDiscoveryProjectsStatement({
        afterProjectId: PROJECT_ID.toString(),
        limit: 0,
      }).params[1],
    ).toBe(1);
    expect(
      buildDiscoveryProjectsStatement({
        afterProjectId: PROJECT_ID.toString(),
        limit: 12.7,
      }).params[1],
    ).toBe(12);
  });
});

describe("listDiscoveryProjectIds", () => {
  // Project ids in order, as Postgres pages them.
  function projectIdsOf(count: number, from: number = 0): Array<string> {
    return Array.from({ length: count }, (_: unknown, index: number) => {
      return `00000000-0000-4000-8000-${(from + index)
        .toString()
        .padStart(12, "0")}`;
    });
  }

  test("every project, however many: a page at a time, each after the last", async () => {
    const all: Array<string> = projectIdsOf(
      DISCOVERY_PROJECTS_PAGE_SIZE * 2 + 5,
    );

    querySpy.mockImplementation((async (
      _sql: string,
      params: Array<unknown>,
    ) => {
      const after: string = params[0] as string;
      const limit: number = params[1] as number;

      return all
        .filter((projectId: string): boolean => {
          return projectId > after;
        })
        .slice(0, limit)
        .map((projectId: string): JSONObject => {
          return { projectId };
        });
    }) as never);

    const ids: Array<ObjectID> =
      await DataSecurityRunner.listDiscoveryProjectIds();

    expect(ids.map(String)).toEqual(all);
    expect(querySpy).toHaveBeenCalledTimes(3);
    expect(
      querySpy.mock.calls.map((call: Array<unknown>): unknown => {
        return (call[1] as Array<unknown>)[0];
      }),
    ).toEqual([
      "00000000-0000-0000-0000-000000000000",
      all[DISCOVERY_PROJECTS_PAGE_SIZE - 1],
      all[DISCOVERY_PROJECTS_PAGE_SIZE * 2 - 1],
    ]);
    expect(querySpy.mock.calls[0]![0]).toBe(
      buildDiscoveryProjectsStatement({
        afterProjectId: "00000000-0000-0000-0000-000000000000",
        limit: DISCOVERY_PROJECTS_PAGE_SIZE,
      }).sql,
    );
  });

  test("a full last page is followed by one more read, which ends the list", async () => {
    const all: Array<string> = projectIdsOf(DISCOVERY_PROJECTS_PAGE_SIZE);

    querySpy.mockImplementation((async (
      _sql: string,
      params: Array<unknown>,
    ) => {
      return all
        .filter((projectId: string): boolean => {
          return projectId > (params[0] as string);
        })
        .map((projectId: string): JSONObject => {
          return { projectId };
        });
    }) as never);

    expect(await DataSecurityRunner.listDiscoveryProjectIds()).toHaveLength(
      DISCOVERY_PROJECTS_PAGE_SIZE,
    );
    expect(querySpy).toHaveBeenCalledTimes(2);
  });

  test("an id that is no project's is left out", async () => {
    querySpy.mockResolvedValue([
      { projectId: PROJECT_ID.toString() },
      { projectId: "not-a-project" },
      { projectId: null },
      {},
    ] as never);

    expect(
      (await DataSecurityRunner.listDiscoveryProjectIds()).map(String),
    ).toEqual([PROJECT_ID.toString()]);
    expect(querySpy).toHaveBeenCalledTimes(1);
  });

  test("a page that names no project past its cursor ends the list, each project listed once", async () => {
    // The same full page over and over, as a broken driver might give it.
    querySpy.mockResolvedValue(
      Array.from({ length: DISCOVERY_PROJECTS_PAGE_SIZE }, () => {
        return { projectId: PROJECT_ID.toString() };
      }) as never,
    );

    const ids: Array<ObjectID> =
      await DataSecurityRunner.listDiscoveryProjectIds();

    expect(querySpy).toHaveBeenCalledTimes(2);
    expect(ids.map(String)).toEqual([PROJECT_ID.toString()]);
  });

  test("a list that cannot be read fails, so the cron's run says so", async () => {
    querySpy.mockRejectedValue(new Error("Postgres went away") as never);

    await expect(DataSecurityRunner.listDiscoveryProjectIds()).rejects.toThrow(
      "Postgres went away",
    );
  });
});

describe("getScanSetup", () => {
  /*
   * The names-and-addresses model (#10373): on for content scans unless the
   * project turned Find Names And Street Addresses off; for the hourly
   * telemetry scan only when the project turned its telemetry switch on
   * too, under it. Each with its own budget of model time.
   */
  describe("the names-and-addresses model", () => {
    async function modelOf(
      scope: "content" | "telemetry" | "none",
    ): Promise<ContentScanOptions["model"]> {
      return (
        await DataSecurityRunner.getScanSetup(PROJECT_ID, undefined, scope)
      ).options.model;
    }

    test("a content scan reads free text with it by default, within the content scan's two minutes", async () => {
      setting = new DataSecuritySetting();

      const model: ContentScanOptions["model"] = await modelOf("content");

      expect(model).toBeDefined();
      expect(model!.budget.limitInMs).toBe(CONTENT_SCAN_MODEL_TIME_IN_MS);
    });

    test("a project that turned it off scans content without it", async () => {
      setting.isModelScanEnabled = false;

      expect(await modelOf("content")).toBeUndefined();
    });

    test("the hourly telemetry scan reads without it until the project turns telemetry on", async () => {
      setting = new DataSecuritySetting();

      expect(await modelOf("telemetry")).toBeUndefined();

      setting.isTelemetryModelScanEnabled = true;

      const model: ContentScanOptions["model"] = await modelOf("telemetry");

      expect(model).toBeDefined();
      expect(model!.budget.limitInMs).toBe(TELEMETRY_SCAN_MODEL_TIME_IN_MS);
      expect(model!.budget.storeLimitInMs).toBe(
        TELEMETRY_STORE_MODEL_TIME_IN_MS,
      );
    });

    test("the telemetry switch does nothing while the switch above it is off", async () => {
      setting.isModelScanEnabled = false;
      setting.isTelemetryModelScanEnabled = true;

      expect(await modelOf("telemetry")).toBeUndefined();
    });

    test("a configuration read never has it", async () => {
      setting = new DataSecuritySetting();

      expect(await modelOf("none")).toBeUndefined();
    });
  });

  test("a scan's limits are the project's, with sensible defaults where it set none", async () => {
    setting.maxObjectsPerScan = 500;
    setting.maxBytesPerObject = 4096;
    setting.maxBytesPerScan = 10485760;
    setting.maxRowsPerTable = 50;
    setting.maxTablesPerScan = 12;

    const custom: ContentScanOptions = (
      await DataSecurityRunner.getScanSetup(PROJECT_ID)
    ).options;

    expect(custom.limits).toEqual({
      maxObjects: 500,
      maxBytesPerObject: 4096,
      maxBytesTotal: 10485760,
      maxRowsPerTable: 50,
      maxTables: 12,
      deadline: new Date(NOW.getTime() + DATA_SECURITY_TURN_TIME_LIMIT_IN_MS),
    });

    setting = new DataSecuritySetting();

    const defaults: ContentScanOptions = (
      await DataSecurityRunner.getScanSetup(PROJECT_ID)
    ).options;

    expect(defaults.limits).toEqual({
      maxObjects: 2000,
      maxBytesPerObject: 65536,
      maxBytesTotal: 52428800,
      maxRowsPerTable: 1000,
      maxTables: 200,
      deadline: new Date(NOW.getTime() + 8 * 60 * 1000),
    });
  });

  test("the project's turned-off types and allowed values, the store's exclusions and last state, and the project's key", async () => {
    setting.disabledDataTypeIds = ["ip-address", "postal-code"];
    setting.allowedValues = ["  Support@Acme.io ", "ACME-TEST-CARD"];
    const store: DataStore = new DataStore(STORE_ID);
    store.scanExclusions = ["logs/", "tmp/"];
    store.contentScanState = { cursor: "exports/2026-10-26" };

    const options: ContentScanOptions = (
      await DataSecurityRunner.getScanSetup(PROJECT_ID, store)
    ).options;

    expect([...options.disabledDataTypeIds]).toEqual([
      "ip-address",
      "postal-code",
    ]);
    expect([...options.allowedValues]).toEqual([
      "support@acme.io",
      "acme-test-card",
    ]);
    expect(options.exclusions).toEqual(["logs/", "tmp/"]);
    expect(options.previousState).toEqual({ cursor: "exports/2026-10-26" });
    expect(options.fingerprintKey).toBe(getFingerprintKey(PROJECT_ID));

    const bare: ContentScanOptions = (
      await DataSecurityRunner.getScanSetup(PROJECT_ID)
    ).options;

    expect(bare.exclusions).toEqual([]);
    expect(bare.previousState).toBeUndefined();
    expect(bare.customDetectors).toEqual([]);
    expect(bare.extraHints).toEqual([]);
  });

  test("the project's enabled custom data types are compiled to detectors, with their name hints, and described for its findings", async () => {
    const loyalty: DataSecurityCustomDataType = new DataSecurityCustomDataType(
      ObjectID.generate(),
    );
    loyalty.name = "Loyalty card number";
    loyalty.pattern = "LOY-[0-9]{6}";
    loyalty.nameHints = ["loyalty card", "loyalty id"];
    loyalty.category = DataCategory.Financial;
    loyalty.sensitivity = DataSensitivity.Confidential;
    const broken: DataSecurityCustomDataType = new DataSecurityCustomDataType(
      ObjectID.generate(),
    );
    broken.name = "Broken";
    broken.pattern = "([unclosed";
    broken.category = DataCategory.BusinessConfidential;
    broken.sensitivity = DataSensitivity.Internal;
    const hintsOnly: DataSecurityCustomDataType =
      new DataSecurityCustomDataType(ObjectID.generate());
    hintsOnly.nameHints = ["badge number"];
    const nameless: DataSecurityCustomDataType =
      new DataSecurityCustomDataType();
    nameless.pattern = "X-[0-9]+";
    customRows = [loyalty, broken, hintsOnly, nameless];

    const setup: {
      options: ContentScanOptions;
      customTypes: Map<string, CustomDataTypeSummary>;
    } = await DataSecurityRunner.getScanSetup(PROJECT_ID);

    expect(
      (
        (
          DataSecurityCustomDataTypeService.findBy as unknown as jest.SpyInstance
        ).mock.calls[0]![0] as { query: JSONObject }
      ).query,
    ).toEqual({ projectId: PROJECT_ID, isEnabled: true });

    const loyaltyId: string = customDataTypeId(loyalty.id!.toString());

    expect(
      setup.options.customDetectors.map((detector: { dataTypeId: string }) => {
        return detector.dataTypeId;
      }),
    ).toEqual([loyaltyId]);

    const detector: {
      findCandidates: (
        text: string,
      ) => Array<{ start: number; end: number; value: string }>;
    } = setup.options.customDetectors[0] as never;

    expect(
      detector
        .findCandidates("Member LOY-123456 and LOY-12 asked")
        .map((candidate: { value: string }): string => {
          return candidate.value;
        }),
    ).toEqual(["LOY-123456"]);
    expect(setup.options.extraHints).toEqual([
      { dataTypeId: loyaltyId, hints: ["loyalty card", "loyalty id"] },
      {
        dataTypeId: customDataTypeId(hintsOnly.id!.toString()),
        hints: ["badge number"],
      },
    ]);
    expect([...setup.customTypes.entries()]).toEqual([
      [
        loyaltyId,
        {
          name: "Loyalty card number",
          category: DataCategory.Financial,
          sensitivity: DataSensitivity.Confidential,
        },
      ],
      [
        customDataTypeId(broken.id!.toString()),
        {
          name: "Broken",
          category: DataCategory.BusinessConfidential,
          sensitivity: DataSensitivity.Internal,
        },
      ],
    ]);
  });
});

describe("claimDueStores", () => {
  test("claims in one statement the stores a worker may scan, holding each for an hour, the longest overdue first", async () => {
    const other: ObjectID = ObjectID.generate();
    claimRows = [
      { _id: STORE_ID.toString(), projectId: PROJECT_ID.toString() },
      { _id: other.toString(), projectId: PROJECT_ID.toString() },
      // A row that is not ids is never handed on.
      { _id: "not-an-id", projectId: PROJECT_ID.toString() },
    ];
    const findSpy: jest.SpyInstance = jest.spyOn(DataStoreService, "findBy");
    const holdSpy: jest.SpyInstance = jest.spyOn(
      DataStoreService,
      "updateColumnsByIdWithoutHooks",
    );

    const claimed: Array<{ projectId: ObjectID; dataStoreId: ObjectID }> =
      await DataSecurityRunner.claimDueStores(50);

    expect(
      claimed.map((store: { projectId: ObjectID; dataStoreId: ObjectID }) => {
        return [store.projectId.toString(), store.dataStoreId.toString()];
      }),
    ).toEqual([
      [PROJECT_ID.toString(), STORE_ID.toString()],
      [PROJECT_ID.toString(), other.toString()],
    ]);

    // The claim is the statement, which holds the stores itself.
    expect(querySpy).toHaveBeenCalledTimes(1);
    expect(querySpy.mock.calls[0]![0]).toBe(
      CLAIM_DUE_DATA_STORES_FOR_WORKERS_STATEMENT,
    );
    expect(querySpy.mock.calls[0]![1]).toEqual([
      NOW,
      [...WORKER_CLAIMED_DATA_STORE_KINDS],
      SubscriptionStatusUtil.getActiveSubscriptionStatuses(),
      50,
      new Date(
        NOW.getTime() + DATA_SECURITY_WORKER_CLAIM_IN_HOURS * HOUR_IN_MS,
      ),
    ]);
    expect(DATA_SECURITY_WORKER_CLAIM_IN_HOURS).toBe(1);
    expect(findSpy).not.toHaveBeenCalled();
    expect(holdSpy).not.toHaveBeenCalled();
  });

  test("the kinds it claims are the ones a worker samples: SQL Server, Elasticsearch and OpenSearch among them", () => {
    expect([...WORKER_CLAIMED_DATA_STORE_KINDS].sort()).toEqual(
      [
        DataStoreKind.AwsS3Bucket,
        DataStoreKind.AzureStorageAccount,
        DataStoreKind.GcpStorageBucket,
        DataStoreKind.GcpBigQueryDataset,
        DataStoreKind.PostgreSql,
        DataStoreKind.MySql,
        DataStoreKind.SqlServer,
        DataStoreKind.Elasticsearch,
        DataStoreKind.OpenSearch,
      ].sort(),
    );
  });

  test("nothing due, or nothing asked for: nothing claimed", async () => {
    claimRows = [];

    expect(await DataSecurityRunner.claimDueStores(50)).toEqual([]);
    expect(await DataSecurityRunner.claimDueStores(0)).toEqual([]);
    // A limit of none never reaches the database.
    expect(querySpy).toHaveBeenCalledTimes(1);
  });
});

describe("scanStore: the workers' rule, asked before any content is read (#8325)", () => {
  test("a store the rule hands out is read: the rule is asked first, for the store, its project, the kinds a worker samples and the served subscriptions", async () => {
    storeOf({
      kind: DataStoreKind.AwsS3Bucket,
      cloudConnectionId: CONNECTION_ID,
    });
    connectionOf("content");

    await DataSecurityRunner.scanStore(PROJECT_ID, STORE_ID);

    expect(querySpy.mock.calls[0]![0]).toBe(
      DATA_STORE_SCANNABLE_BY_WORKERS_STATEMENT,
    );
    expect(querySpy.mock.calls[0]![1]).toEqual([
      STORE_ID.toString(),
      PROJECT_ID.toString(),
      [...WORKER_CLAIMED_DATA_STORE_KINDS],
      SubscriptionStatusUtil.getActiveSubscriptionStatuses(),
    ]);
    expect(querySpy.mock.invocationCallOrder[0]!).toBeLessThan(
      (DataStoreService.findOneBy as unknown as jest.Mock).mock
        .invocationCallOrder[0]!,
    );
    expect(sampleSpy).toHaveBeenCalledTimes(1);
    expect(recordScanSpy).toHaveBeenCalledTimes(1);
  });

  /*
   * The rule is SQL (getWorkerContentScannableSql): what makes it refuse is
   * read condition by condition in DataStoreContentScanSchedule's test, and
   * run against Postgres in DataStoreProbeClaimPostgres's. Here, what the
   * scan does when it refuses: for each of these the statement finds no row.
   */
  test.each([
    ["the store's Scan Content switch turned off after the claim"],
    ["the project's Scan Content switch turned off after the claim"],
    ["the project suspended, blocked or deleted after the claim"],
    ["the store archived, or given a scan probe, after the claim"],
    ["a scan Scan Now queued for a store no claim hands out"],
  ])("%s: nothing is read, and nothing written", async () => {
    storeOf({
      kind: DataStoreKind.AwsS3Bucket,
      cloudConnectionId: CONNECTION_ID,
    });
    connectionOf("content");
    scannableRows = [];

    await DataSecurityRunner.scanStore(PROJECT_ID, STORE_ID);

    expect(DataStoreService.findOneBy).not.toHaveBeenCalled();
    expect(
      DataSecuritySettingService.getOrCreateForProject,
    ).not.toHaveBeenCalled();
    expect(CloudConnectionService.findOneBy).not.toHaveBeenCalled();
    expect(settingsSpy).not.toHaveBeenCalled();
    expect(awsReaderSpy).not.toHaveBeenCalled();
    expect(sampleSpy).not.toHaveBeenCalled();
    expect(sampleDatabaseSpy).not.toHaveBeenCalled();
    expect(recordScanSpy).not.toHaveBeenCalled();
    expect(recordFailedSpy).not.toHaveBeenCalled();
  });

  test("a database the rule refuses is never connected to", async () => {
    storeOf({
      kind: DataStoreKind.PostgreSql,
      connectionString: "postgres://reader:x@db.internal/app",
    });
    scannableRows = [];

    await DataSecurityRunner.scanStore(PROJECT_ID, STORE_ID);

    expect(
      DatabaseConnectionGuard.assertDatabaseConnectionAllowed,
    ).not.toHaveBeenCalled();
    expect(sampleDatabaseSpy).not.toHaveBeenCalled();
  });

  test("the rule failing to answer is a failure of the job, before any content is read", async () => {
    storeOf({
      kind: DataStoreKind.AwsS3Bucket,
      cloudConnectionId: CONNECTION_ID,
    });
    connectionOf("content");
    querySpy.mockRejectedValueOnce(new Error("Postgres went away"));

    await expect(
      DataSecurityRunner.scanStore(PROJECT_ID, STORE_ID),
    ).rejects.toThrow("Postgres went away");
    expect(sampleSpy).not.toHaveBeenCalled();
    expect(recordScanSpy).not.toHaveBeenCalled();
  });
});

/*
 * And asked again before anything is written: a scan reads for minutes, 8 for a bucket, and a
 * switch turned off, or a project suspended, while it read kept its findings and their masked
 * samples - the window OneUptime issue #8391 closed for a probe's results.
 */
describe("scanStore: the workers' rule, asked again before anything is written", () => {
  function scansAsked(): Array<number> {
    return querySpy.mock.calls
      .map((call: Array<unknown>, index: number): number => {
        return call[0] === DATA_STORE_SCANNABLE_BY_WORKERS_STATEMENT
          ? querySpy.mock.invocationCallOrder[index]!
          : -1;
      })
      .filter((order: number): boolean => {
        return order >= 0;
      });
  }

  function bucket(): ContentScanResult {
    return {
      ...emptyContentScanResult(),
      locations: [
        {
          location: "exports/*.csv",
          locationKind: DataStoreLocationKind.Object,
          classifications: [classification("email-address")],
        },
      ],
      objectsRead: 4,
    };
  }

  test("the normal case: asked before the read and again after it, then written", async () => {
    storeOf({
      kind: DataStoreKind.AwsS3Bucket,
      cloudConnectionId: CONNECTION_ID,
    });
    connectionOf("content");
    sampleSpy.mockResolvedValue(bucket());

    await DataSecurityRunner.scanStore(PROJECT_ID, STORE_ID);

    const asked: Array<number> = scansAsked();

    expect(asked).toHaveLength(2);
    // Once before the read, once after it and before the write.
    expect(asked[0]!).toBeLessThan(sampleSpy.mock.invocationCallOrder[0]!);
    expect(asked[1]!).toBeGreaterThan(sampleSpy.mock.invocationCallOrder[0]!);
    expect(asked[1]!).toBeLessThan(recordScanSpy.mock.invocationCallOrder[0]!);
    // The same question both times.
    expect(
      querySpy.mock.calls.filter((call: Array<unknown>): boolean => {
        return call[0] === DATA_STORE_SCANNABLE_BY_WORKERS_STATEMENT;
      }),
    ).toEqual([
      [
        DATA_STORE_SCANNABLE_BY_WORKERS_STATEMENT,
        [
          STORE_ID.toString(),
          PROJECT_ID.toString(),
          [...WORKER_CLAIMED_DATA_STORE_KINDS],
          SubscriptionStatusUtil.getActiveSubscriptionStatuses(),
        ],
      ],
      [
        DATA_STORE_SCANNABLE_BY_WORKERS_STATEMENT,
        [
          STORE_ID.toString(),
          PROJECT_ID.toString(),
          [...WORKER_CLAIMED_DATA_STORE_KINDS],
          SubscriptionStatusUtil.getActiveSubscriptionStatuses(),
        ],
      ],
    ]);
    expect(recordScanSpy).toHaveBeenCalledTimes(1);
  });

  test.each([
    ["the store's Scan Content switch turned off while the scan read"],
    ["the project's Scan Content switch turned off while the scan read"],
    ["the project suspended, blocked or deleted while the scan read"],
    ["the store archived, or given a scan probe, while the scan read"],
  ])(
    "%s: what it read of the bucket is not written, nor a failure",
    async () => {
      storeOf({
        kind: DataStoreKind.AwsS3Bucket,
        cloudConnectionId: CONNECTION_ID,
      });
      connectionOf("content");
      sampleSpy.mockImplementation(async (): Promise<ContentScanResult> => {
        // Turned off while the bucket was read.
        scannableRows = [];
        return bucket();
      });

      await DataSecurityRunner.scanStore(PROJECT_ID, STORE_ID);

      expect(sampleSpy).toHaveBeenCalledTimes(1);
      expect(recordScanSpy).not.toHaveBeenCalled();
      expect(recordFailedSpy).not.toHaveBeenCalled();
    },
  );

  test("a database whose switch was turned off while it was read: nothing of it written", async () => {
    storeOf({
      kind: DataStoreKind.PostgreSql,
      connectionString: "postgres://reader:x@db.internal/app",
    });
    sampleDatabaseSpy.mockImplementation(
      async (): Promise<ContentScanResult> => {
        scannableRows = [];
        return bucket();
      },
    );

    await DataSecurityRunner.scanStore(PROJECT_ID, STORE_ID);

    expect(sampleDatabaseSpy).toHaveBeenCalledTimes(1);
    expect(recordScanSpy).not.toHaveBeenCalled();
    expect(recordFailedSpy).not.toHaveBeenCalled();
  });

  test("a scan that would be recorded as skipped, of a store turned off meanwhile: nothing recorded", async () => {
    storeOf({
      kind: DataStoreKind.AwsS3Bucket,
      cloudConnectionId: CONNECTION_ID,
    });
    connectionOf("configuration");
    // Scannable when the scan starts, not when it would write.
    scannableAnswers = [[{ _id: STORE_ID.toString() }], []];

    await DataSecurityRunner.scanStore(PROJECT_ID, STORE_ID);

    expect(scansAsked()).toHaveLength(2);
    expect(recordFailedSpy).not.toHaveBeenCalled();
    expect(recordScanSpy).not.toHaveBeenCalled();
  });

  test("the rule failing to answer after the read: the scan is recorded as failed, and nothing it read is written", async () => {
    storeOf({
      kind: DataStoreKind.AwsS3Bucket,
      cloudConnectionId: CONNECTION_ID,
    });
    connectionOf("content");
    sampleSpy.mockResolvedValue(bucket());

    const answer: (sql: string) => Promise<unknown> =
      querySpy.getMockImplementation() as (sql: string) => Promise<unknown>;
    let asked: number = 0;

    querySpy.mockImplementation(async (sql: string): Promise<unknown> => {
      if (sql === DATA_STORE_SCANNABLE_BY_WORKERS_STATEMENT && ++asked === 2) {
        throw new Error("Postgres went away");
      }

      return await answer(sql);
    });

    await DataSecurityRunner.scanStore(PROJECT_ID, STORE_ID);

    expect(recordScanSpy).not.toHaveBeenCalled();
    expect(recordFailedSpy).toHaveBeenCalledTimes(1);
    expect(
      (recordFailedSpy.mock.calls[0]![0] as { errorMessage: string })
        .errorMessage,
    ).toBe("Postgres went away");
  });

  test("a store turned back on before the write: written as usual", async () => {
    storeOf({
      kind: DataStoreKind.AwsS3Bucket,
      cloudConnectionId: CONNECTION_ID,
    });
    connectionOf("content");
    sampleSpy.mockResolvedValue(bucket());
    scannableAnswers = [
      [{ _id: STORE_ID.toString() }],
      [{ _id: STORE_ID.toString() }],
    ];

    await DataSecurityRunner.scanStore(PROJECT_ID, STORE_ID);

    expect(recordScanSpy).toHaveBeenCalledTimes(1);
  });
});

describe("scanStore: what the cloud connection allows", () => {
  test("a bucket is sampled when its connection granted content reads, within the project's setup", async () => {
    storeOf({
      kind: DataStoreKind.AwsS3Bucket,
      cloudConnectionId: CONNECTION_ID,
    });
    connectionOf("content");
    setting.contentScanIntervalInHours = 6;
    const found: ContentScanResult = {
      ...emptyContentScanResult(),
      locations: [
        {
          location: "exports/*.csv",
          locationKind: DataStoreLocationKind.Object,
          classifications: [classification("email-address")],
        },
      ],
      objectsRead: 4,
    };
    sampleSpy.mockResolvedValue(found);

    await DataSecurityRunner.scanStore(PROJECT_ID, STORE_ID);

    expect(settingsSpy).toHaveBeenCalledWith(connectionRow);
    expect(awsReaderSpy).toHaveBeenCalledWith(SETTINGS, {
      connectionId: connectionRow!.id,
      bucket: "customer-exports",
      region: "eu-west-1",
      accountNumber: "123456789012",
    });
    expect(
      (sampleSpy.mock.calls[0]![1] as ContentScanOptions).fingerprintKey,
    ).toBe(getFingerprintKey(PROJECT_ID));
    expect(recordScanSpy).toHaveBeenCalledWith({
      projectId: PROJECT_ID,
      dataStoreId: STORE_ID,
      kind: DataSecurityScanKind.Content,
      result: found,
      startedAt: NOW,
      keepMaskedSamples: true,
      contentScanIntervalInHours: 6,
      customDataTypes: new Map(),
    });
  });

  test("a connection granted configuration only: the bucket is checked, never sampled, and the scan says why", async () => {
    storeOf({
      kind: DataStoreKind.AwsS3Bucket,
      cloudConnectionId: CONNECTION_ID,
    });
    connectionOf("configuration");

    await DataSecurityRunner.scanStore(PROJECT_ID, STORE_ID);

    expect(awsReaderSpy).not.toHaveBeenCalled();
    expect(sampleSpy).not.toHaveBeenCalled();
    expect(skippedWith()).toEqual({
      projectId: PROJECT_ID,
      dataStoreId: STORE_ID,
      kind: DataSecurityScanKind.Content,
      startedAt: NOW,
      status: DataSecurityScanStatus.Skipped,
      errorMessage:
        "Content scanning needs the connection's content permission, or a connection string for a store you run.",
    });
  });

  test("a connection that is off, gone, or a bucket with no connection: nothing is sampled", async () => {
    for (const arrange of [
      (): void => {
        storeOf({
          kind: DataStoreKind.GcpStorageBucket,
          cloudConnectionId: CONNECTION_ID,
        });
        connectionOf(undefined, CloudProvider.GCP);
      },
      (): void => {
        storeOf({
          kind: DataStoreKind.AwsS3Bucket,
          cloudConnectionId: CONNECTION_ID,
        });
        connectionRow = null;
      },
      (): void => {
        storeOf({ kind: DataStoreKind.AzureStorageAccount });
      },
    ]) {
      recordFailedSpy.mockClear();
      arrange();

      await DataSecurityRunner.scanStore(PROJECT_ID, STORE_ID);

      expect(skippedWith()["status"]).toBe(DataSecurityScanStatus.Skipped);
    }

    expect(sampleSpy).not.toHaveBeenCalled();
    expect(settingsSpy).not.toHaveBeenCalled();
  });

  test("a store not enabled for content scans, scanned by a probe, or gone is left alone", async () => {
    for (const arrange of [
      (): void => {
        storeOf({
          kind: DataStoreKind.AwsS3Bucket,
          isContentScanEnabled: false,
        });
      },
      (): void => {
        storeOf({
          kind: DataStoreKind.PostgreSql,
          scanProbeId: ObjectID.generate(),
        });
      },
      (): void => {
        storeRow = null;
      },
    ]) {
      arrange();
      await DataSecurityRunner.scanStore(PROJECT_ID, STORE_ID);
    }

    expect(
      DataSecuritySettingService.getOrCreateForProject,
    ).not.toHaveBeenCalled();
    expect(recordScanSpy).not.toHaveBeenCalled();
    expect(recordFailedSpy).not.toHaveBeenCalled();
  });

  test("a project that turned content scans off reads nothing", async () => {
    storeOf({
      kind: DataStoreKind.AwsS3Bucket,
      cloudConnectionId: CONNECTION_ID,
    });
    connectionOf("content");
    setting.isContentScanEnabled = false;

    await DataSecurityRunner.scanStore(PROJECT_ID, STORE_ID);

    expect(sampleSpy).not.toHaveBeenCalled();
    expect(recordScanSpy).not.toHaveBeenCalled();
    expect(recordFailedSpy).not.toHaveBeenCalled();
  });

  test("a project that keeps no samples says so to the writer", async () => {
    storeOf({
      kind: DataStoreKind.AwsS3Bucket,
      cloudConnectionId: CONNECTION_ID,
    });
    connectionOf("content");
    setting.keepMaskedSamples = false;

    await DataSecurityRunner.scanStore(PROJECT_ID, STORE_ID);

    expect(
      (recordScanSpy.mock.calls[0]![0] as { keepMaskedSamples: boolean })
        .keepMaskedSamples,
    ).toBe(false);
  });

  test("a Cloud Storage bucket is read through its own reader", async () => {
    storeOf({
      kind: DataStoreKind.GcpStorageBucket,
      name: "acme-backups",
      cloudConnectionId: CONNECTION_ID,
    });
    connectionOf("content", CloudProvider.GCP);

    await DataSecurityRunner.scanStore(PROJECT_ID, STORE_ID);

    expect(gcsReaderSpy).toHaveBeenCalledWith(SETTINGS, {
      connectionId: CONNECTION_ID.toString(),
      bucket: "acme-backups",
    });
    expect(recordScanSpy).toHaveBeenCalledTimes(1);
  });

  test("a PostgreSQL or MySQL database is sampled with its connection string, by engine; without one it is skipped", async () => {
    for (const [kind, engine] of [
      [DataStoreKind.PostgreSql, "postgresql"],
      [DataStoreKind.MySql, "mysql"],
    ] as Array<[DataStoreKind, string]>) {
      sampleDatabaseSpy.mockClear();
      storeOf({
        kind,
        connectionString: "postgres://reader:x@db.internal/app",
      });

      await DataSecurityRunner.scanStore(PROJECT_ID, STORE_ID);

      expect(sampleDatabaseSpy.mock.calls[0]![0]).toEqual({
        engine,
        connectionString: "postgres://reader:x@db.internal/app",
      });
    }

    recordFailedSpy.mockClear();
    storeOf({ kind: DataStoreKind.PostgreSql });

    await DataSecurityRunner.scanStore(PROJECT_ID, STORE_ID);

    expect(recordFailedSpy.mock.calls[0]![0]).toMatchObject({
      status: DataSecurityScanStatus.Skipped,
    });
  });

  test("a SQL Server database is sampled with its connection string, as SQL Server (#8322)", async () => {
    storeOf({
      kind: DataStoreKind.SqlServer,
      connectionString: "mssql://reader:x@sql.internal:1433/app",
    });

    await DataSecurityRunner.scanStore(PROJECT_ID, STORE_ID);

    // It was claimed every hour and skipped: "needs ... a connection string".
    expect(recordFailedSpy).not.toHaveBeenCalled();
    expect(sampleDatabaseSpy).toHaveBeenCalledTimes(1);
    expect(sampleDatabaseSpy.mock.calls[0]![0]).toEqual({
      engine: "sqlserver",
      connectionString: "mssql://reader:x@sql.internal:1433/app",
    });
    expect(scanned()).toEqual(emptyContentScanResult());
  });

  test("a SQL Server database with no connection string is skipped, and says why", async () => {
    storeOf({ kind: DataStoreKind.SqlServer });

    await DataSecurityRunner.scanStore(PROJECT_ID, STORE_ID);

    expect(sampleDatabaseSpy).not.toHaveBeenCalled();
    expect(skippedWith()["status"]).toBe(DataSecurityScanStatus.Skipped);
  });

  test("a kind no reader can sample is skipped", async () => {
    storeOf({
      kind: DataStoreKind.AwsRdsInstance,
      cloudConnectionId: CONNECTION_ID,
    });
    connectionOf("content");

    await DataSecurityRunner.scanStore(PROJECT_ID, STORE_ID);

    expect(skippedWith()["status"]).toBe(DataSecurityScanStatus.Skipped);
  });

  test("a scan that fails is recorded as failed, with what went wrong", async () => {
    storeOf({
      kind: DataStoreKind.AwsS3Bucket,
      cloudConnectionId: CONNECTION_ID,
    });
    connectionOf("content");
    sampleSpy.mockRejectedValue(new Error("AccessDenied: s3:GetObject"));

    await DataSecurityRunner.scanStore(PROJECT_ID, STORE_ID);

    expect(skippedWith()).toEqual({
      projectId: PROJECT_ID,
      dataStoreId: STORE_ID,
      kind: DataSecurityScanKind.Content,
      startedAt: NOW,
      errorMessage: "AccessDenied: s3:GetObject",
    });
  });
});

describe("scanStore: an Azure storage account's containers", () => {
  function partOf(
    container: string,
    overrides: Partial<ContentScanResult>,
  ): ContentScanResult {
    return {
      ...emptyContentScanResult(),
      locations: [
        {
          location: "exports/*.csv",
          locationKind: DataStoreLocationKind.Object,
          classifications: [classification("email-address")],
        },
      ],
      readLog: [`exports/${container}.csv`],
      objectsRead: 2,
      rowsRead: 10,
      bytesRead: 100,
      warnings: [`${container}: one object was too large`],
      ...overrides,
    };
  }

  test("every container is sampled and merged into one scan, each location and read prefixed by its container", async () => {
    storeOf({
      kind: DataStoreKind.AzureStorageAccount,
      name: "acmecustomerfiles",
      cloudConnectionId: CONNECTION_ID,
    });
    connectionOf("content", CloudProvider.Azure);
    containersSpy.mockResolvedValue(["exports", "backups"]);
    sampleSpy.mockImplementation(async (reader: ObjectStoreReader) => {
      return reader.description === "azure://exports"
        ? partOf("exports", {
            fingerprints: { "email-address": [1, 2, 3] },
            plaintextPasswordFields: ["users.csv.password"],
            estimatedRecords: 40,
          })
        : partOf("backups", {
            fingerprints: {
              "email-address": [9, 9, 9],
              "phone-number": [4, 5, 6],
            },
            estimatedRecords: 2,
            isComplete: false,
          });
    });

    await DataSecurityRunner.scanStore(PROJECT_ID, STORE_ID);

    expect(containersSpy).toHaveBeenCalledWith(SETTINGS, {
      connectionId: CONNECTION_ID.toString(),
      accountName: "acmecustomerfiles",
    });
    expect(
      azureReaderSpy.mock.calls.map((call: Array<unknown>) => {
        return call[1];
      }),
    ).toEqual([
      {
        connectionId: CONNECTION_ID.toString(),
        accountName: "acmecustomerfiles",
        containerName: "exports",
      },
      {
        connectionId: CONNECTION_ID.toString(),
        accountName: "acmecustomerfiles",
        containerName: "backups",
      },
    ]);

    const merged: ContentScanResult = scanned();

    expect(
      merged.locations.map((location: { location: string }) => {
        return location.location;
      }),
    ).toEqual(["exports/exports/*.csv", "backups/exports/*.csv"]);
    expect(merged.readLog).toEqual([
      "exports/exports/exports.csv",
      "backups/exports/backups.csv",
    ]);
    expect(merged.objectsRead).toBe(4);
    expect(merged.rowsRead).toBe(20);
    expect(merged.bytesRead).toBe(200);
    expect(merged.warnings).toEqual([
      "exports: one object was too large",
      "backups: one object was too large",
    ]);
    expect(merged.plaintextPasswordFields).toEqual(["users.csv.password"]);
    // A data type's first sketch is kept: one container's values, not a mix.
    expect(merged.fingerprints).toEqual({
      "email-address": [1, 2, 3],
      "phone-number": [4, 5, 6],
    });
    expect(merged.estimatedRecords).toBe(42);
    expect(merged.isComplete).toBe(false);
  });

  test("at most ten containers are sampled, and the scan then says it read only part", async () => {
    storeOf({
      kind: DataStoreKind.AzureStorageAccount,
      name: "acmecustomerfiles",
      cloudConnectionId: CONNECTION_ID,
    });
    connectionOf("content", CloudProvider.Azure);
    containersSpy.mockResolvedValue(
      Array.from({ length: 12 }, (_value: unknown, index: number): string => {
        return `container-${index}`;
      }),
    );

    await DataSecurityRunner.scanStore(PROJECT_ID, STORE_ID);

    expect(sampleSpy).toHaveBeenCalledTimes(10);
    expect(scanned().isComplete).toBe(false);
  });

  test("an account with no containers is a complete scan that found nothing", async () => {
    storeOf({
      kind: DataStoreKind.AzureStorageAccount,
      name: "acmeempty",
      cloudConnectionId: CONNECTION_ID,
    });
    connectionOf("content", CloudProvider.Azure);

    await DataSecurityRunner.scanStore(PROJECT_ID, STORE_ID);

    expect(sampleSpy).not.toHaveBeenCalled();
    expect(scanned()).toEqual(emptyContentScanResult());
  });
});

describe("scanStore: a BigQuery dataset", () => {
  test("its sampled tables are classified column by column, and the dataset is read from its resource name", async () => {
    storeOf({
      kind: DataStoreKind.GcpBigQueryDataset,
      name: "crm",
      cloudConnectionId: CONNECTION_ID,
      providerResourceId:
        "//bigquery.googleapis.com/projects/acme-prod/datasets/crm",
    });
    connectionOf("content", CloudProvider.GCP);
    setting.maxTablesPerScan = 5;
    const rows: Array<Record<string, unknown>> = [];

    for (let index: number = 0; index < 8; index++) {
      rows.push({
        customer_email: `zq${index}.buyer@acme-shop.io`,
        plan: "pro",
      });
    }

    const sampleSpyBigQuery: jest.SpyInstance = jest
      .spyOn(GcpReader, "readBigQuerySample")
      .mockResolvedValue({
        tables: [
          { table: "customers", columns: ["customer_email", "plan"], rows },
        ],
        warnings: ["The orders table could not be read."],
      } as never);

    await DataSecurityRunner.scanStore(PROJECT_ID, STORE_ID);

    expect(sampleSpyBigQuery.mock.calls[0]![1]).toEqual({
      connectionId: CONNECTION_ID.toString(),
      projectId: "acme-prod",
      datasetId: "crm",
      maxTables: 5,
      maxRowsPerTable: 1000,
    });

    const result: ContentScanResult = scanned();

    expect(result.readLog).toEqual(["customers"]);
    expect(result.rowsRead).toBe(8);
    expect(
      result.locations.map((location: { location: string }) => {
        return location.location;
      }),
    ).toEqual(["customers.customer_email"]);
    expect(result.locations[0]!.locationKind).toBe(
      DataStoreLocationKind.Column,
    );
    expect(result.locations[0]!.classifications[0]!.dataTypeId).toBe(
      "email-address",
    );
    expect(result.fingerprints["email-address"]).toHaveLength(128);
    expect(result.warnings).toEqual(["The orders table could not be read."]);
    expect(result.isComplete).toBe(true);
  });
});

describe("dueConnections", () => {
  const OTHER_PROJECT_ID: ObjectID = new ObjectID(
    "55555555-5555-4555-8555-555555555555",
  );

  function connectionNamed(
    id: ObjectID,
    projectId: ObjectID,
    level: string | undefined,
    provider: CloudProvider = CloudProvider.AWS,
  ): CloudConnection {
    const connection: CloudConnection = new CloudConnection(id);
    connection.projectId = projectId;
    connection.provider = provider;
    connection.config = level === undefined ? {} : { dataSecurity: level };
    return connection;
  }

  function hoursAgo(hours: number): Date {
    return new Date(NOW.getTime() - hours * HOUR_IN_MS);
  }

  /*
   * Each connection's last configuration read of the last day, as Postgres
   * answers LAST_CONFIGURATION_READS_STATEMENT: a row per connection for
   * its reads of every account, with no account, and a row per account a
   * read of only some read (accountIds, #12625), each the newest.
   */
  function readsAre(
    reads: Array<{
      connection: CloudConnection;
      startedAt: Date | string;
      accountIds?: Array<string> | undefined;
    }>,
  ): jest.Mock {
    const query: jest.Mock = jest.fn(async () => {
      const rows: Map<
        string,
        {
          cloudConnectionId: string;
          accountId: string | null;
          lastReadAt: Date | string;
        }
      > = new Map();

      for (const read of reads) {
        for (const accountId of read.accountIds || [null]) {
          const cloudConnectionId: string = read.connection.id!.toString();
          const key: string = `${cloudConnectionId}|${accountId}`;
          const known: { lastReadAt: Date | string } | undefined =
            rows.get(key);

          if (
            !known ||
            new Date(read.startedAt).getTime() >
              new Date(known.lastReadAt).getTime()
          ) {
            rows.set(key, {
              cloudConnectionId,
              accountId,
              lastReadAt: read.startedAt,
            });
          }
        }
      }

      return [...rows.values()];
    });

    jest
      .spyOn(DataSecurityScanService, "getRepository")
      .mockReturnValue({ manager: { query } } as never);

    return query;
  }

  // What the change log answers: each account's newest change, as ClickHouse writes it.
  function changesAre(
    changes: Array<{
      projectId: ObjectID;
      provider?: CloudProvider | undefined;
      accountId: string;
      changedAt: Date;
    }>,
  ): jest.SpyInstance {
    return jest.spyOn(ChangeEventService, "executeQuery").mockResolvedValue({
      json: async () => {
        return {
          data: changes.map(
            (change: {
              projectId: ObjectID;
              provider?: CloudProvider | undefined;
              accountId: string;
              changedAt: Date;
            }) => {
              return {
                projectId: change.projectId.toString(),
                cloudProvider: change.provider || CloudProvider.AWS,
                cloudAccountId: change.accountId,
                // An Int64, which ClickHouse's JSON quotes.
                changedAtInMs: String(change.changedAt.getTime()),
              };
            },
          ),
        };
      },
    } as never);
  }

  // The project's accounts, each with the connection that reads it.
  function accountsAre(
    accounts: Array<{
      projectId: ObjectID;
      provider?: CloudProvider | undefined;
      accountId: string;
      connection?: CloudConnection | undefined;
    }>,
  ): jest.SpyInstance {
    return jest.spyOn(CloudAccountService, "findBy").mockResolvedValue(
      accounts.map(
        (data: {
          projectId: ObjectID;
          provider?: CloudProvider | undefined;
          accountId: string;
          connection?: CloudConnection | undefined;
        }): CloudAccount => {
          const account: CloudAccount = new CloudAccount();
          account.projectId = data.projectId;
          account.provider = data.provider || CloudProvider.AWS;
          account.accountId = data.accountId;

          if (data.connection) {
            account.cloudConnectionId = data.connection.id!;
          }

          return account;
        },
      ) as never,
    );
  }

  /*
   * The project's cloud connections, as Postgres answers the due read's
   * statement (buildDataSecurityConnectionsStatement): the enabled ones
   * whose `dataSecurity` setting is one of the statement's levels, after
   * its id, in id order, up to its limit.
   */
  function connectionsAre(connections: Array<CloudConnection>): jest.Mock {
    const query: jest.Mock = jest.fn(
      async (_sql: string, params: Array<unknown>) => {
        const [afterConnectionId, limit, key, levels] = params as [
          string,
          number,
          string,
          Array<string>,
        ];

        return connections
          .filter((connection: CloudConnection): boolean => {
            const level: unknown = (connection.config || {})[key];

            return (
              connection.isEnabled !== false &&
              Boolean(connection.projectId) &&
              typeof level === "string" &&
              levels.includes(level) &&
              connection.id!.toString() > afterConnectionId
            );
          })
          .sort((a: CloudConnection, b: CloudConnection): number => {
            return a.id!.toString() < b.id!.toString() ? -1 : 1;
          })
          .slice(0, limit)
          .map((connection: CloudConnection) => {
            return {
              cloudConnectionId: connection.id!.toString(),
              projectId: connection.projectId!.toString(),
              provider: connection.provider,
            };
          });
      },
    );

    jest
      .spyOn(CloudConnectionService, "getRepository")
      .mockReturnValue({ manager: { query } } as never);

    return query;
  }

  async function dueIds(): Promise<Array<string>> {
    return (await DataSecurityRunner.dueConnections()).map(
      (item: { cloudConnectionId: ObjectID }): string => {
        return item.cloudConnectionId.toString();
      },
    );
  }

  test("a connection on for Data Security and not read for a day is due; one read since is not", async () => {
    const unread: CloudConnection = connectionNamed(
      ObjectID.generate(),
      PROJECT_ID,
      "content",
    );
    const read: CloudConnection = connectionNamed(
      ObjectID.generate(),
      PROJECT_ID,
      "configuration",
    );
    const off: CloudConnection = connectionNamed(
      ObjectID.generate(),
      PROJECT_ID,
      undefined,
    );
    const connectionsSpy: jest.Mock = connectionsAre([unread, read, off]);
    const scansSpy: jest.Mock = readsAre([
      { connection: read, startedAt: hoursAgo(23) },
    ]);
    changesAre([]);

    const due: Array<{ projectId: ObjectID; cloudConnectionId: ObjectID }> =
      await DataSecurityRunner.dueConnections();

    expect(due).toEqual([
      { projectId: PROJECT_ID, cloudConnectionId: unread.id! },
    ]);
    // The connections Data Security is on for, from the first id, in one statement.
    expect(connectionsSpy).toHaveBeenCalledTimes(1);
    expect(connectionsSpy.mock.calls[0]![0]).toBe(
      buildDataSecurityConnectionsStatement({
        afterConnectionId: "00000000-0000-0000-0000-000000000000",
        limit: DATA_SECURITY_CONNECTIONS_PAGE_SIZE,
      }).sql,
    );
    expect(connectionsSpy.mock.calls[0]![1]).toEqual([
      "00000000-0000-0000-0000-000000000000",
      DATA_SECURITY_CONNECTIONS_PAGE_SIZE,
      "dataSecurity",
      ["configuration", "content"],
    ]);

    // Each connection's last read of the last day, in one statement.
    expect(scansSpy).toHaveBeenCalledTimes(1);
    expect(scansSpy.mock.calls[0]![0]).toBe(LAST_CONFIGURATION_READS_STATEMENT);
    expect(scansSpy.mock.calls[0]![1]).toEqual([
      DataSecurityScanKind.Configuration,
      hoursAgo(CONFIGURATION_READ_INTERVAL_IN_HOURS),
    ]);
  });

  test("each connection's last read is a row of its own, however many reads the day holds", () => {
    const sql: string = LAST_CONFIGURATION_READS_STATEMENT;

    // The newest of the connection's reads, of any outcome: a failed read waits a day too.
    expect(sql).toContain(
      'SELECT "scan"."cloudConnectionId", "account"."accountId", MAX("scan"."startedAt") AS "lastReadAt" FROM "DataSecurityScan" AS "scan"',
    );
    expect(sql).toContain(
      'GROUP BY "scan"."cloudConnectionId", "account"."accountId"',
    );
    expect(sql).toContain('"scan"."kind" = $1 AND "scan"."startedAt" >= $2');
    expect(sql).toContain('"scan"."cloudConnectionId" IS NOT NULL');
    expect(sql).toContain('"scan"."deletedAt" IS NULL');
    expect(sql).not.toContain('"status"');
    // No cut: at most a row per connection, never a day's reads stopped at LIMIT_MAX.
    expect(sql).not.toContain("LIMIT");
  });

  test("a read of only some accounts is a row for each account it read; a read of every one, a row with none (#12625)", () => {
    const sql: string = LAST_CONFIGURATION_READS_STATEMENT;

    // Kept apart by the account: a read of some never stands for the day's read of all.
    expect(sql).toContain(
      `LEFT JOIN LATERAL jsonb_array_elements_text(CASE WHEN jsonb_typeof("scan"."accountScope") = 'array' THEN "scan"."accountScope" END) AS "account"("accountId") ON TRUE`,
    );
  });

  test("a change before the connection's last read was seen by it", async () => {
    const connection: CloudConnection = connectionNamed(
      ObjectID.generate(),
      PROJECT_ID,
      "configuration",
    );
    connectionsAre([connection]);
    // As Postgres may hand a time back: as text.
    readsAre([{ connection, startedAt: hoursAgo(1).toISOString() }]);
    accountsAre([
      { projectId: PROJECT_ID, accountId: "111111111111", connection },
    ]);
    changesAre([
      {
        projectId: PROJECT_ID,
        accountId: "111111111111",
        changedAt: hoursAgo(2),
      },
    ]);

    expect(await dueIds()).toEqual([]);
  });

  test("a change in one of its accounts after its last read makes a connection due once that read is 3 hours old", async () => {
    const settled: CloudConnection = connectionNamed(
      ObjectID.generate(),
      PROJECT_ID,
      "configuration",
    );
    const recent: CloudConnection = connectionNamed(
      ObjectID.generate(),
      PROJECT_ID,
      "configuration",
    );
    const before: CloudConnection = connectionNamed(
      ObjectID.generate(),
      PROJECT_ID,
      "content",
    );
    connectionsAre([settled, recent, before]);
    readsAre([
      { connection: settled, startedAt: hoursAgo(4) },
      { connection: recent, startedAt: hoursAgo(2) },
      { connection: before, startedAt: hoursAgo(4) },
    ]);
    accountsAre([
      { projectId: PROJECT_ID, accountId: "111111111111", connection: settled },
      { projectId: PROJECT_ID, accountId: "222222222222", connection: recent },
      { projectId: PROJECT_ID, accountId: "333333333333", connection: before },
    ]);
    changesAre([
      {
        projectId: PROJECT_ID,
        accountId: "111111111111",
        changedAt: hoursAgo(3.5),
      },
      // Seen since a read 2 hours ago: it waits for the read to be 3 hours old.
      {
        projectId: PROJECT_ID,
        accountId: "222222222222",
        changedAt: hoursAgo(1),
      },
      // Before the last read, which saw it.
      {
        projectId: PROJECT_ID,
        accountId: "333333333333",
        changedAt: hoursAgo(5),
      },
    ]);

    expect(await dueIds()).toEqual([settled.id!.toString()]);
  });

  test("the change waits, and is read once the read before it is old enough", async () => {
    const connection: CloudConnection = connectionNamed(
      ObjectID.generate(),
      PROJECT_ID,
      "configuration",
    );
    connectionsAre([connection]);
    accountsAre([
      { projectId: PROJECT_ID, accountId: "111111111111", connection },
    ]);
    changesAre([
      {
        projectId: PROJECT_ID,
        accountId: "111111111111",
        changedAt: hoursAgo(2.5),
      },
    ]);

    // Read 2 hours 59 minutes ago: not yet.
    readsAre([
      { connection, startedAt: new Date(hoursAgo(3).getTime() + 60 * 1000) },
    ]);
    expect(await dueIds()).toEqual([]);

    // Read exactly 3 hours ago: now.
    readsAre([{ connection, startedAt: hoursAgo(3) }]);
    expect(await dueIds()).toEqual([connection.id!.toString()]);
  });

  /*
   * An AWS organization connection reads many accounts (#12625): a change
   * in one of them is read in that account alone, and each account waits
   * on its own last read. Only a read of every account is the day's.
   */
  describe("a read of only the accounts that changed (#12625)", () => {
    const FIRST: string = "111111111111";
    const SECOND: string = "222222222222";
    const THIRD: string = "333333333333";

    function organization(): CloudConnection {
      const connection: CloudConnection = connectionNamed(
        ObjectID.generate(),
        PROJECT_ID,
        "configuration",
      );

      connectionsAre([connection]);
      accountsAre(
        [FIRST, SECOND, THIRD].map((accountId: string) => {
          return { projectId: PROJECT_ID, accountId, connection };
        }),
      );

      return connection;
    }

    function changedIn(
      changes: Array<{ accountId: string; changedAt: Date }>,
    ): void {
      changesAre(
        changes.map((change: { accountId: string; changedAt: Date }) => {
          return { projectId: PROJECT_ID, ...change };
        }),
      );
    }

    test("a change in one account of an AWS connection reads that account alone", async () => {
      const connection: CloudConnection = organization();
      readsAre([{ connection, startedAt: hoursAgo(6) }]);
      changedIn([{ accountId: SECOND, changedAt: hoursAgo(5) }]);

      expect(await DataSecurityRunner.dueConnections()).toEqual([
        {
          projectId: PROJECT_ID,
          cloudConnectionId: connection.id!,
          accountIds: [SECOND],
        },
      ]);
    });

    test("the accounts that changed are read together, in order, each named once", async () => {
      const connection: CloudConnection = organization();
      readsAre([{ connection, startedAt: hoursAgo(6) }]);
      changedIn([
        { accountId: THIRD, changedAt: hoursAgo(5) },
        { accountId: ` ${FIRST} `, changedAt: hoursAgo(4) },
        { accountId: FIRST, changedAt: hoursAgo(2) },
      ]);

      expect(await DataSecurityRunner.dueConnections()).toEqual([
        {
          projectId: PROJECT_ID,
          cloudConnectionId: connection.id!,
          accountIds: [FIRST, THIRD],
        },
      ]);
    });

    test("each account waits on its own last read: a read of it alone, or the last read of every account", async () => {
      const connection: CloudConnection = organization();
      changedIn([
        { accountId: FIRST, changedAt: hoursAgo(0.5) },
        { accountId: SECOND, changedAt: hoursAgo(0.5) },
        // Before the read of it alone, which saw it.
        { accountId: THIRD, changedAt: hoursAgo(3) },
      ]);

      // The first and third were read alone an hour ago: the first's change waits for that read to be 3 hours old.
      readsAre([
        { connection, startedAt: hoursAgo(10) },
        {
          connection,
          startedAt: hoursAgo(1),
          accountIds: [FIRST, THIRD],
        },
      ]);
      expect(await DataSecurityRunner.dueConnections()).toEqual([
        {
          projectId: PROJECT_ID,
          cloudConnectionId: connection.id!,
          accountIds: [SECOND],
        },
      ]);

      // Read alone 3 hours ago: the first's change is read now, with the second's.
      readsAre([
        { connection, startedAt: hoursAgo(10) },
        {
          connection,
          startedAt: hoursAgo(3),
          accountIds: [FIRST, THIRD],
        },
      ]);
      expect(await DataSecurityRunner.dueConnections()).toEqual([
        {
          projectId: PROJECT_ID,
          cloudConnectionId: connection.id!,
          accountIds: [FIRST, SECOND],
        },
      ]);
    });

    test("a read of every account since a read of some is the account's last read", async () => {
      const connection: CloudConnection = organization();
      changedIn([{ accountId: FIRST, changedAt: hoursAgo(1.5) }]);
      readsAre([
        { connection, startedAt: hoursAgo(5), accountIds: [FIRST] },
        { connection, startedAt: hoursAgo(1) },
      ]);

      expect(await dueIds()).toEqual([]);
    });

    test("only a read of every account is the day's: reads of some accounts alone never put it off", async () => {
      const connection: CloudConnection = organization();
      changedIn([]);

      // Every account read 23 hours ago, and some since: nothing is due.
      readsAre([
        { connection, startedAt: hoursAgo(23) },
        { connection, startedAt: hoursAgo(2), accountIds: [FIRST] },
      ]);
      expect(await DataSecurityRunner.dueConnections()).toEqual([]);

      // Some accounts read in the last day, and not every one: every one is read.
      readsAre([
        { connection, startedAt: hoursAgo(2), accountIds: [FIRST] },
        { connection, startedAt: hoursAgo(5), accountIds: [SECOND, THIRD] },
      ]);
      expect(await DataSecurityRunner.dueConnections()).toEqual([
        { projectId: PROJECT_ID, cloudConnectionId: connection.id! },
      ]);
    });

    test("a change the log names no account of reads every account, whatever else changed", async () => {
      const connection: CloudConnection = organization();
      readsAre([{ connection, startedAt: hoursAgo(6) }]);
      changedIn([
        { accountId: FIRST, changedAt: hoursAgo(5) },
        { accountId: "", changedAt: hoursAgo(5) },
      ]);

      expect(await DataSecurityRunner.dueConnections()).toEqual([
        { projectId: PROJECT_ID, cloudConnectionId: connection.id! },
      ]);
    });

    test("an Azure or Google Cloud connection is read whole, whichever of its accounts changed", async () => {
      const azure: CloudConnection = connectionNamed(
        ObjectID.generate(),
        PROJECT_ID,
        "configuration",
        CloudProvider.Azure,
      );
      const gcp: CloudConnection = connectionNamed(
        ObjectID.generate(),
        PROJECT_ID,
        "configuration",
        CloudProvider.GCP,
      );
      connectionsAre([azure, gcp]);
      readsAre([
        { connection: azure, startedAt: hoursAgo(6) },
        { connection: gcp, startedAt: hoursAgo(6) },
      ]);
      accountsAre([
        {
          projectId: PROJECT_ID,
          provider: CloudProvider.Azure,
          accountId: "9f6c3b1e-2d4a-4c8b-9e7f-1a2b3c4d5e6f",
          connection: azure,
        },
        {
          projectId: PROJECT_ID,
          provider: CloudProvider.GCP,
          accountId: "123456789012",
          connection: gcp,
        },
      ]);
      changesAre([
        {
          projectId: PROJECT_ID,
          provider: CloudProvider.Azure,
          accountId: "9f6c3b1e-2d4a-4c8b-9e7f-1a2b3c4d5e6f",
          changedAt: hoursAgo(5),
        },
        {
          projectId: PROJECT_ID,
          provider: CloudProvider.GCP,
          accountId: "123456789012",
          changedAt: hoursAgo(5),
        },
      ]);

      const due: Array<DataSecurityConnectionRead> =
        await DataSecurityRunner.dueConnections();

      expect(
        due
          .map((read: DataSecurityConnectionRead): string => {
            return read.cloudConnectionId.toString();
          })
          .sort(),
      ).toEqual([azure.id!.toString(), gcp.id!.toString()].sort());
      expect(
        due.map((read: DataSecurityConnectionRead): unknown => {
          return read.accountIds;
        }),
      ).toEqual([undefined, undefined]);
    });

    test("a change in an account no data-security connection reads is read in that account of each AWS connection of its project", async () => {
      const first: CloudConnection = connectionNamed(
        ObjectID.generate(),
        PROJECT_ID,
        "configuration",
      );
      const second: CloudConnection = connectionNamed(
        ObjectID.generate(),
        PROJECT_ID,
        "content",
      );
      connectionsAre([first, second]);
      readsAre([
        { connection: first, startedAt: hoursAgo(6) },
        { connection: second, startedAt: hoursAgo(6) },
      ]);
      accountsAre([]);
      changedIn([{ accountId: "888888888888", changedAt: hoursAgo(4) }]);

      const due: Array<DataSecurityConnectionRead> =
        await DataSecurityRunner.dueConnections();

      expect(
        due
          .map((read: DataSecurityConnectionRead): string => {
            return `${read.cloudConnectionId.toString()} ${read.accountIds}`;
          })
          .sort(),
      ).toEqual(
        [
          `${first.id!.toString()} 888888888888`,
          `${second.id!.toString()} 888888888888`,
        ].sort(),
      );
    });

    test("a row of a read of some accounts that names none is no read of every account, and an account's newest read counts", async () => {
      const connection: CloudConnection = organization();
      const id: string = connection.id!.toString();
      changedIn([{ accountId: FIRST, changedAt: hoursAgo(1.5) }]);

      function rowsAre(
        rows: Array<{
          cloudConnectionId: string;
          accountId: string | null;
          lastReadAt: Date;
        }>,
      ): void {
        jest.spyOn(DataSecurityScanService, "getRepository").mockReturnValue({
          manager: {
            query: jest.fn(async () => {
              return rows;
            }),
          },
        } as never);
      }

      // A blank account, newer than any read: every account is still unread for the day.
      rowsAre([
        { cloudConnectionId: id, accountId: " ", lastReadAt: hoursAgo(0.5) },
        { cloudConnectionId: id, accountId: FIRST, lastReadAt: hoursAgo(1) },
      ]);
      expect(await DataSecurityRunner.dueConnections()).toEqual([
        { projectId: PROJECT_ID, cloudConnectionId: connection.id! },
      ]);

      // The account's read an hour ago saw its change, whichever row came last.
      rowsAre([
        { cloudConnectionId: id, accountId: null, lastReadAt: hoursAgo(6) },
        { cloudConnectionId: id, accountId: FIRST, lastReadAt: hoursAgo(1) },
        {
          cloudConnectionId: id,
          accountId: ` ${FIRST}`,
          lastReadAt: hoursAgo(4),
        },
      ]);
      expect(await dueIds()).toEqual([]);
    });
  });

  test("a change is the connection's that reads its account: another connection of the project is not read for it", async () => {
    const reader: CloudConnection = connectionNamed(
      ObjectID.generate(),
      PROJECT_ID,
      "configuration",
    );
    const neighbour: CloudConnection = connectionNamed(
      ObjectID.generate(),
      PROJECT_ID,
      "configuration",
    );
    connectionsAre([reader, neighbour]);
    readsAre([
      { connection: reader, startedAt: hoursAgo(6) },
      { connection: neighbour, startedAt: hoursAgo(6) },
    ]);
    accountsAre([
      { projectId: PROJECT_ID, accountId: "111111111111", connection: reader },
      {
        projectId: PROJECT_ID,
        accountId: "222222222222",
        connection: neighbour,
      },
    ]);
    changesAre([
      {
        projectId: PROJECT_ID,
        accountId: "111111111111",
        changedAt: hoursAgo(5),
      },
    ]);

    expect(await dueIds()).toEqual([reader.id!.toString()]);
  });

  test("a change in an account no data-security connection reads is every data-security connection's of its project and cloud", async () => {
    const first: CloudConnection = connectionNamed(
      ObjectID.generate(),
      PROJECT_ID,
      "configuration",
    );
    const second: CloudConnection = connectionNamed(
      ObjectID.generate(),
      PROJECT_ID,
      "content",
    );
    const azure: CloudConnection = connectionNamed(
      ObjectID.generate(),
      PROJECT_ID,
      "configuration",
      CloudProvider.Azure,
    );
    const elsewhere: CloudConnection = connectionNamed(
      ObjectID.generate(),
      OTHER_PROJECT_ID,
      "configuration",
    );
    // Reads the account, but not for Data Security.
    const inventoryOnly: CloudConnection = connectionNamed(
      ObjectID.generate(),
      PROJECT_ID,
      undefined,
    );
    connectionsAre([first, second, azure, elsewhere, inventoryOnly]);
    readsAre(
      [first, second, azure, elsewhere].map((connection: CloudConnection) => {
        return { connection, startedAt: hoursAgo(6) };
      }),
    );
    accountsAre([
      {
        projectId: PROJECT_ID,
        accountId: "777777777777",
        connection: inventoryOnly,
      },
    ]);
    changesAre([
      // The account of a connection off for Data Security.
      {
        projectId: PROJECT_ID,
        accountId: "777777777777",
        changedAt: hoursAgo(5),
      },
      // An account no connection reads.
      {
        projectId: PROJECT_ID,
        accountId: "888888888888",
        changedAt: hoursAgo(4),
      },
    ]);

    expect((await dueIds()).sort()).toEqual(
      [first.id!.toString(), second.id!.toString()].sort(),
    );
  });

  test("the provider and project are matched whatever their letters", async () => {
    const connection: CloudConnection = connectionNamed(
      ObjectID.generate(),
      PROJECT_ID,
      "configuration",
      CloudProvider.Azure,
    );
    connectionsAre([connection]);
    readsAre([{ connection, startedAt: hoursAgo(6) }]);
    accountsAre([]);
    jest.spyOn(ChangeEventService, "executeQuery").mockResolvedValue({
      json: async () => {
        return {
          data: [
            {
              projectId: PROJECT_ID.toString().toUpperCase(),
              cloudProvider: "AZURE",
              cloudAccountId: "9F6C3B1E-2D4A-4C8B-9E7F-1A2B3C4D5E6F",
              changedAtInMs: String(hoursAgo(5).getTime()),
            },
          ],
        };
      },
    } as never);

    expect(await dueIds()).toEqual([connection.id!.toString()]);
  });

  test("an Azure subscription's change is its reader's, matched whatever the letters of its id", async () => {
    const reader: CloudConnection = connectionNamed(
      ObjectID.generate(),
      PROJECT_ID,
      "configuration",
      CloudProvider.Azure,
    );
    const neighbour: CloudConnection = connectionNamed(
      ObjectID.generate(),
      PROJECT_ID,
      "configuration",
      CloudProvider.Azure,
    );
    connectionsAre([reader, neighbour]);
    readsAre([
      { connection: reader, startedAt: hoursAgo(6) },
      { connection: neighbour, startedAt: hoursAgo(6) },
    ]);
    accountsAre([
      {
        projectId: PROJECT_ID,
        provider: CloudProvider.Azure,
        accountId: "9f6c3b1e-2d4a-4c8b-9e7f-1a2b3c4d5e6f",
        connection: reader,
      },
    ]);
    changesAre([
      {
        projectId: PROJECT_ID,
        provider: CloudProvider.Azure,
        accountId: "9F6C3B1E-2D4A-4C8B-9E7F-1A2B3C4D5E6F",
        changedAt: hoursAgo(5),
      },
    ]);

    expect(await dueIds()).toEqual([reader.id!.toString()]);
  });

  test("the accounts are looked up once, for the projects and accounts the changes name", async () => {
    const connection: CloudConnection = connectionNamed(
      ObjectID.generate(),
      PROJECT_ID,
      "configuration",
    );
    connectionsAre([connection]);
    readsAre([{ connection, startedAt: hoursAgo(6) }]);
    const accountsSpy: jest.SpyInstance = accountsAre([]);
    changesAre([
      {
        projectId: PROJECT_ID,
        accountId: "111111111111",
        changedAt: hoursAgo(5),
      },
      {
        projectId: OTHER_PROJECT_ID,
        accountId: " 111111111111 ",
        changedAt: hoursAgo(5),
      },
      {
        projectId: OTHER_PROJECT_ID,
        accountId: "222222222222",
        changedAt: hoursAgo(4),
      },
      // A change the log names no account of is its project's.
      { projectId: OTHER_PROJECT_ID, accountId: "", changedAt: hoursAgo(4) },
    ]);

    await DataSecurityRunner.dueConnections();

    expect(accountsSpy).toHaveBeenCalledTimes(1);

    const findBy: {
      query: Record<string, RawOperator>;
      select: JSONObject;
      limit: number;
    } = accountsSpy.mock.calls[0]![0];

    expect(
      Object.values(findBy.query["projectId"]!.objectLiteralParameters)[0],
    ).toEqual([PROJECT_ID.toString(), OTHER_PROJECT_ID.toString()]);
    expect(
      Object.values(findBy.query["accountId"]!.objectLiteralParameters)[0],
    ).toEqual(["111111111111", "222222222222"]);
    expect(findBy.select).toEqual({
      projectId: true,
      provider: true,
      accountId: true,
      cloudConnectionId: true,
    });
    expect(findBy.limit).toBe(LIMIT_MAX);
  });

  test("with no change in the last day, no account is looked up", async () => {
    const connection: CloudConnection = connectionNamed(
      ObjectID.generate(),
      PROJECT_ID,
      "configuration",
    );
    connectionsAre([connection]);
    readsAre([{ connection, startedAt: hoursAgo(6) }]);
    const accountsSpy: jest.SpyInstance = accountsAre([]);
    changesAre([]);

    expect(await dueIds()).toEqual([]);
    expect(accountsSpy).not.toHaveBeenCalled();
  });

  test("with no connection on for Data Security, neither the reads nor the change log is read", async () => {
    connectionsAre([
      connectionNamed(ObjectID.generate(), PROJECT_ID, undefined),
      connectionNamed(ObjectID.generate(), PROJECT_ID, "off"),
    ]);
    const scansSpy: jest.Mock = readsAre([]);
    const changesSpy: jest.SpyInstance = changesAre([]);

    expect(await dueIds()).toEqual([]);
    expect(scansSpy).not.toHaveBeenCalled();
    expect(changesSpy).not.toHaveBeenCalled();
  });

  test("the change log is read once, for the last day's changes", async () => {
    const connection: CloudConnection = connectionNamed(
      ObjectID.generate(),
      PROJECT_ID,
      "configuration",
    );
    connectionsAre([connection]);
    readsAre([]);
    const changesSpy: jest.SpyInstance = changesAre([]);

    await DataSecurityRunner.dueConnections();

    expect(changesSpy).toHaveBeenCalledTimes(1);
    expect((changesSpy.mock.calls[0]![0] as Statement).query_params).toEqual(
      buildPostureChangesStatement(
        hoursAgo(CONFIGURATION_READ_INTERVAL_IN_HOURS),
      ).query_params,
    );
  });

  test("when cloud changes cannot be read, connections are judged by their last read alone", async () => {
    const read: CloudConnection = connectionNamed(
      ObjectID.generate(),
      PROJECT_ID,
      "content",
    );
    const unread: CloudConnection = connectionNamed(
      ObjectID.generate(),
      PROJECT_ID,
      "content",
    );
    connectionsAre([read, unread]);
    readsAre([{ connection: read, startedAt: hoursAgo(20) }]);
    jest
      .spyOn(ChangeEventService, "executeQuery")
      .mockRejectedValue(new Error("ClickHouse went away"));

    expect(await dueIds()).toEqual([unread.id!.toString()]);
    expect(errorSpy).toHaveBeenCalledWith(
      "DataSecurity: could not read cloud changes:",
    );
  });

  test("a row the change log cannot date is passed over", async () => {
    const connection: CloudConnection = connectionNamed(
      ObjectID.generate(),
      PROJECT_ID,
      "content",
    );
    connectionsAre([connection]);
    readsAre([{ connection, startedAt: hoursAgo(20) }]);
    accountsAre([]);
    jest.spyOn(ChangeEventService, "executeQuery").mockResolvedValue({
      json: async () => {
        return {
          data: [
            {
              projectId: PROJECT_ID.toString(),
              cloudProvider: "aws",
              cloudAccountId: "111111111111",
              changedAtInMs: "not a time",
            },
            {
              projectId: "",
              cloudProvider: "aws",
              cloudAccountId: "111111111111",
              changedAtInMs: String(hoursAgo(5).getTime()),
            },
          ],
        };
      },
    } as never);

    expect(await dueIds()).toEqual([]);
  });

  test("past 5,000 connections, every one Data Security is on for is judged, a page at a time (#12626)", async () => {
    const on: Array<CloudConnection> = [];
    const all: Array<CloudConnection> = [];

    // 5,003 connections never read, beside as many with Data Security off or unset.
    for (let index: number = 0; index < 5_003; index++) {
      const connection: CloudConnection = connectionNamed(
        ObjectID.generate(),
        index % 2 === 0 ? PROJECT_ID : OTHER_PROJECT_ID,
        index % 3 === 0 ? "content" : "configuration",
      );
      on.push(connection);
      all.push(
        connection,
        connectionNamed(
          ObjectID.generate(),
          PROJECT_ID,
          index % 2 === 0 ? "off" : undefined,
        ),
      );
    }

    const connectionsSpy: jest.Mock = connectionsAre(all);
    readsAre([]);
    changesAre([]);

    const due: Array<string> = await dueIds();
    const onIds: Array<string> = on
      .map((connection: CloudConnection): string => {
        return connection.id!.toString();
      })
      .sort();

    expect(due).toHaveLength(5_003);
    expect([...due].sort()).toEqual(onIds);

    // Five full pages and a short one, each after the last id of the page before.
    expect(connectionsSpy).toHaveBeenCalledTimes(6);
    expect(
      connectionsSpy.mock.calls.map((call: Array<unknown>): unknown => {
        return (call[1] as Array<unknown>)[0];
      }),
    ).toEqual([
      "00000000-0000-0000-0000-000000000000",
      onIds[999],
      onIds[1999],
      onIds[2999],
      onIds[3999],
      onIds[4999],
    ]);
  });

  test("a small page reads every connection Data Security is on for, in id order, and a full last page is followed by an empty one", async () => {
    const on: Array<CloudConnection> = [];

    for (let index: number = 0; index < 4; index++) {
      on.push(
        connectionNamed(ObjectID.generate(), PROJECT_ID, "configuration"),
      );
    }

    const disabled: CloudConnection = connectionNamed(
      ObjectID.generate(),
      PROJECT_ID,
      "content",
    );
    disabled.isEnabled = false;
    const connectionsSpy: jest.Mock = connectionsAre([
      ...on,
      disabled,
      connectionNamed(ObjectID.generate(), PROJECT_ID, "off"),
    ]);
    const onIds: Array<string> = on
      .map((connection: CloudConnection): string => {
        return connection.id!.toString();
      })
      .sort();

    const listed: Array<CloudConnection> =
      await DataSecurityRunner.listDataSecurityConnections(2);

    expect(
      listed.map((connection: CloudConnection): string => {
        return connection.id!.toString();
      }),
    ).toEqual(onIds);
    expect(listed[0]!.projectId).toEqual(PROJECT_ID);
    expect(listed[0]!.provider).toBe(CloudProvider.AWS);
    expect(
      connectionsSpy.mock.calls.map((call: Array<unknown>): unknown => {
        return call[1];
      }),
    ).toEqual([
      [
        "00000000-0000-0000-0000-000000000000",
        2,
        "dataSecurity",
        ["configuration", "content"],
      ],
      [onIds[1], 2, "dataSecurity", ["configuration", "content"]],
      [onIds[3], 2, "dataSecurity", ["configuration", "content"]],
    ]);
  });

  test("a row with no valid id or project is passed over, and a page that moves on to no later id ends the read", async () => {
    const first: string = "0192f1a0-0000-7000-8000-000000000001";
    const second: string = "0192f1a0-0000-7000-8000-000000000002";
    // A stand-in that answers every statement with the same full page.
    const query: jest.Mock = jest.fn(async () => {
      return [
        { cloudConnectionId: "not an id", projectId: PROJECT_ID.toString() },
        { cloudConnectionId: first, projectId: PROJECT_ID.toString() },
        { cloudConnectionId: second, projectId: null, provider: "aws" },
      ];
    });
    jest
      .spyOn(CloudConnectionService, "getRepository")
      .mockReturnValue({ manager: { query } } as never);

    const listed: Array<CloudConnection> =
      await DataSecurityRunner.listDataSecurityConnections(3);

    expect(
      listed.map((connection: CloudConnection): string => {
        return connection.id!.toString();
      }),
    ).toEqual([first]);
    // The second statement starts after the row with no project, and ends the read.
    expect(query).toHaveBeenCalledTimes(2);
    expect((query.mock.calls[1] as Array<Array<unknown>>)[1]![0]).toBe(second);
  });

  test("an answer that is not a list of rows lists no connection", async () => {
    const query: jest.Mock = jest.fn(async () => {
      return undefined;
    });
    jest
      .spyOn(CloudConnectionService, "getRepository")
      .mockReturnValue({ manager: { query } } as never);

    expect(await DataSecurityRunner.listDataSecurityConnections()).toEqual([]);
    expect(query).toHaveBeenCalledTimes(1);
  });
});

describe("buildDataSecurityConnectionsStatement (#12626)", () => {
  test("the enabled connections of a project Data Security is on for, after an id, in id order, with no config loaded", () => {
    const statement: { sql: string; params: Array<unknown> } =
      buildDataSecurityConnectionsStatement({
        afterConnectionId: CONNECTION_ID.toString(),
        limit: 250,
      });

    expect(statement.sql).toContain('FROM "CloudConnection" c');
    expect(statement.sql).toContain('c."deletedAt" IS NULL');
    expect(statement.sql).toContain('c."isEnabled" = true');
    expect(statement.sql).toContain('c."projectId" IS NOT NULL');
    // The level is read in the statement: a connection off takes no place in a page.
    expect(statement.sql).toContain('c."config" ->> $3 = ANY($4::text[])');
    expect(statement.sql).toContain('c."_id" > $1::uuid');
    expect(statement.sql).toContain('ORDER BY c."_id" ASC');
    expect(statement.sql).toContain("LIMIT $2");
    expect(statement.sql.split("FROM")[0]).not.toContain('"config"');
    expect(statement.params).toEqual([
      CONNECTION_ID.toString(),
      250,
      "dataSecurity",
      ["configuration", "content"],
    ]);
  });

  test("its levels are the ones getConnectionDataSecurityLevel reads as on", () => {
    const levels: Array<string> = buildDataSecurityConnectionsStatement({
      afterConnectionId: CONNECTION_ID.toString(),
      limit: 1,
    }).params[3] as Array<string>;

    for (const level of CLOUD_CONNECTION_DATA_SECURITY_LEVELS) {
      expect(levels.includes(level)).toBe(
        getConnectionDataSecurityLevel({ dataSecurity: level }) !== "off",
      );
    }

    expect(levels).not.toContain("off");
  });

  test("its limit is a whole number of at least one", () => {
    expect(
      buildDataSecurityConnectionsStatement({
        afterConnectionId: CONNECTION_ID.toString(),
        limit: 0,
      }).params[1],
    ).toBe(1);
    expect(
      buildDataSecurityConnectionsStatement({
        afterConnectionId: CONNECTION_ID.toString(),
        limit: 12.7,
      }).params[1],
    ).toBe(12);
  });
});

describe("buildPostureChangesStatement", () => {
  const SINCE: Date = new Date("2026-10-26T12:00:00.000Z");

  test("reads each account's newest change that makes a read due, a row per project, cloud and account", () => {
    const statement: Statement = buildPostureChangesStatement(SINCE);
    const sql: string = statement.query.replace(/\s+/g, " ");
    const params: Array<unknown> = Object.values(statement.query_params);

    expect(sql).toMatch(
      /^SELECT projectId, attributes\[\{p0:String\}\] AS cloudProvider, attributes\[\{p1:String\}\] AS cloudAccountId, toUnixTimestamp64Milli\(max\(time\)\) AS changedAtInMs FROM /,
    );
    expect(sql).toContain(
      `.${AnalyticsTableName.ChangeEvent} WHERE time >= {p2:DateTime64(9)}`,
    );
    expect(sql).toContain(
      "GROUP BY projectId, cloudProvider, cloudAccountId LIMIT {p",
    );
    expect(sql).toContain("retentionDate >= now()");
    expect(statement.query_params["p0"]).toBe(
      ChangeEventAttribute.CloudProvider,
    );
    expect(statement.query_params["p1"]).toBe(
      ChangeEventAttribute.CloudAccountId,
    );
    expect(params).toContain(MAX_CHANGED_ACCOUNTS_READ);
  });

  test("a change counts when the cloud's log recorded it, it is one that changes a store's exposure, and it did not fail", () => {
    const statement: Statement = buildPostureChangesStatement(SINCE);
    const params: Array<unknown> = Object.values(statement.query_params);

    expect(params).toContain(ChangeEventAttribute.Source);
    expect(params).toContain(ChangeEventSource.Cloud);
    expect(params).toContain(ChangeEventAttribute.CloudOperation);
    expect(params).toContainEqual([...POSTURE_CHANGING_OPERATIONS]);
    expect(params).toContain(ChangeEventAttribute.Status);
    expect(params).toContain(ChangeEventStatus.Failed);
  });

  test("a DynamoDB UpdateTable counts unless it says it changed nothing a read reads: auto scaling's throughput is left out", () => {
    const statement: Statement = buildPostureChangesStatement(SINCE);
    const sql: string = statement.query.replace(/\s+/g, " ");
    const index: number = Object.entries(statement.query_params).findIndex(
      ([, value]: [string, unknown]): boolean => {
        return value === ChangeEventAttribute.CloudChangesPosture;
      },
    );

    expect(index).toBeGreaterThan(-1);
    // A change that says nothing - every other operation's, an older one's - is kept.
    expect(sql).toContain(
      `attributes[{p${index}:String}] != {p${index + 1}:String}`,
    );
    expect(statement.query_params[`p${index + 1}`]).toBe("false");
  });

  test("carries every value as a parameter, never in its text", () => {
    const sql: string = buildPostureChangesStatement(SINCE).query;

    for (const literal of [
      "oneuptime.change.source",
      "oneuptime.cloud.operation",
      "oneuptime.cloud.changes_posture",
      "dynamodb:UpdateTable",
      "'cloud'",
      "'false'",
    ]) {
      expect([literal, sql.includes(literal)]).toEqual([literal, false]);
    }

    expect(buildPostureChangesStatement(SINCE).query_params["p2"]).toBe(
      "2026-10-26 12:00:00.000000000",
    );
  });
});

describe("countRequests", () => {
  test("counts every request it hands on, answered or refused, and hands back the answer", async () => {
    const answer: DataSourceHttpResponse = {
      statusCode: 200,
      bodyText: "{}",
      bodyJson: {},
    };
    let calls: number = 0;
    const counted: CountedTransport = countRequests(
      async (): Promise<DataSourceHttpResponse> => {
        calls++;

        if (calls === 3) {
          throw new Error("socket hang up");
        }

        return answer;
      },
    );

    expect(counted.count()).toBe(0);
    expect(
      await counted.transport({ url: "https://sts.amazonaws.com/" } as never),
    ).toBe(answer);
    await counted.transport({ url: "https://s3.amazonaws.com/" } as never);
    await expect(
      counted.transport({ url: "https://s3.amazonaws.com/" } as never),
    ).rejects.toThrow("socket hang up");
    expect(counted.count()).toBe(3);
  });

  test("each read counts its own", async () => {
    const send: CloudConnectorTransport =
      async (): Promise<DataSourceHttpResponse> => {
        return { statusCode: 204, bodyText: "", bodyJson: undefined };
      };
    const first: CountedTransport = countRequests(send);
    const second: CountedTransport = countRequests(send);

    await first.transport({} as never);
    await first.transport({} as never);
    await second.transport({} as never);

    expect([first.count(), second.count()]).toEqual([2, 1]);
  });
});

describe("readConnection", () => {
  function readResult(complete: boolean): CloudDataSecurityReadResult {
    return {
      stores: [
        {
          identity: {
            kind: DataStoreKind.AwsS3Bucket,
            name: "customer-exports",
            providerResourceId: "arn:aws:s3:::customer-exports",
            accountNumber: "123456789012",
          },
          posture: {},
          access: [],
        },
      ],
      warnings: ["s3:GetBucketLogging was denied."],
      complete,
    };
  }

  test("reads an AWS connection with the project's connected accounts, and records what it found", async () => {
    connectionOf("configuration");
    accountRows = [{ accountId: "123456789012" }, { accountId: "" }];
    const readSpy: jest.SpyInstance = jest
      .spyOn(AwsReader, "readAwsDataSecurity")
      .mockResolvedValue(readResult(true));
    const recordSpy: jest.SpyInstance = jest
      .spyOn(DataSecurityDiscovery, "recordCloudReads")
      .mockResolvedValue(1);
    const scanSpy: jest.SpyInstance = jest
      .spyOn(DataSecurityScanService, "create")
      .mockResolvedValue(new DataSecurityScan() as never);

    await DataSecurityRunner.readConnection(PROJECT_ID, CONNECTION_ID);

    expect(readSpy).toHaveBeenCalledWith(SETTINGS, {
      projectId: PROJECT_ID,
      connectionId: CONNECTION_ID,
      connectedAccountIds: ["123456789012"],
      transport: expect.any(Function),
    });
    expect(querySpy.mock.calls[0]![1]).toEqual([PROJECT_ID.toString(), "aws"]);
    expect(recordSpy).toHaveBeenCalledWith({
      projectId: PROJECT_ID,
      cloudConnectionId: CONNECTION_ID,
      provider: DataStoreProvider.Aws,
      result: readResult(true),
    });

    const scan: DataSecurityScan = (
      scanSpy.mock.calls[0]![0] as CreateBy<DataSecurityScan>
    ).data;

    expect(scan.kind).toBe(DataSecurityScanKind.Configuration);
    expect(scan.status).toBe(DataSecurityScanStatus.Succeeded);
    expect(scan.cloudConnectionId?.toString()).toBe(CONNECTION_ID.toString());
    expect(scan.storesRead).toBe(1);
    expect(scan.findingsFound).toBe(0);
    expect(scan.readLog).toEqual(["customer-exports"]);
    expect(scan.warnings).toEqual(["s3:GetBucketLogging was denied."]);
    expect(scan.startedAt).toEqual(NOW);
  });

  test("Azure and Google Cloud connections go to their own readers, and a partial read says so", async () => {
    const azureSpy: jest.SpyInstance = jest
      .spyOn(AzureReader, "readAzureDataSecurity")
      .mockResolvedValue(readResult(false));
    const gcpSpy: jest.SpyInstance = jest
      .spyOn(GcpReader, "readGcpDataSecurity")
      .mockResolvedValue(readResult(true));
    const recordSpy: jest.SpyInstance = jest
      .spyOn(DataSecurityDiscovery, "recordCloudReads")
      .mockResolvedValue(1);
    const scanSpy: jest.SpyInstance = jest
      .spyOn(DataSecurityScanService, "create")
      .mockResolvedValue(new DataSecurityScan() as never);
    accountRows = [{ accountId: "sub-1" }];

    connectionOf("content", CloudProvider.Azure);
    await DataSecurityRunner.readConnection(PROJECT_ID, CONNECTION_ID);
    connectionOf("content", CloudProvider.GCP);
    await DataSecurityRunner.readConnection(PROJECT_ID, CONNECTION_ID);

    expect(azureSpy).toHaveBeenCalledWith(SETTINGS, {
      projectId: PROJECT_ID.toString(),
      connectionId: CONNECTION_ID.toString(),
      connectedSubscriptionIds: ["sub-1"],
      transport: expect.any(Function),
    });
    expect(gcpSpy).toHaveBeenCalledWith(SETTINGS, {
      projectId: PROJECT_ID.toString(),
      connectionId: CONNECTION_ID.toString(),
      connectedProjectIds: ["sub-1"],
      transport: expect.any(Function),
    });
    expect(
      recordSpy.mock.calls.map((call: Array<unknown>) => {
        return (call[0] as { provider: DataStoreProvider }).provider;
      }),
    ).toEqual([DataStoreProvider.Azure, DataStoreProvider.Gcp]);
    expect(
      (scanSpy.mock.calls[0]![0] as CreateBy<DataSecurityScan>).data.status,
    ).toBe(DataSecurityScanStatus.PartlySucceeded);
  });

  test("a connection that is off, disabled, or of another project is not read", async () => {
    const readSpy: jest.SpyInstance = jest.spyOn(
      AwsReader,
      "readAwsDataSecurity",
    );

    connectionOf(undefined);
    await DataSecurityRunner.readConnection(PROJECT_ID, CONNECTION_ID);
    connectionOf("content", CloudProvider.AWS, false);
    await DataSecurityRunner.readConnection(PROJECT_ID, CONNECTION_ID);
    connectionRow = null;
    await DataSecurityRunner.readConnection(PROJECT_ID, CONNECTION_ID);

    expect(
      (
        (CloudConnectionService.findOneBy as unknown as jest.SpyInstance).mock
          .calls[0]![0] as { query: JSONObject }
      ).query,
    ).toEqual({ _id: CONNECTION_ID, projectId: PROJECT_ID });
    expect(readSpy).not.toHaveBeenCalled();
    expect(settingsSpy).not.toHaveBeenCalled();
  });

  test("a read that fails is recorded as a failed configuration scan on the connection", async () => {
    connectionOf("configuration");
    jest
      .spyOn(AwsReader, "readAwsDataSecurity")
      .mockRejectedValue(new Error("The role cannot be assumed."));

    await DataSecurityRunner.readConnection(PROJECT_ID, CONNECTION_ID);

    expect(recordFailedSpy).toHaveBeenCalledWith({
      projectId: PROJECT_ID,
      cloudConnectionId: CONNECTION_ID,
      kind: DataSecurityScanKind.Configuration,
      startedAt: NOW,
      errorMessage: "The role cannot be assumed.",
      requestsMade: 0,
    });
  });

  /*
   * A read the changes in some accounts made due (#12625): an AWS
   * organization connection reads only those, and its scan says which, so
   * the day's read of every account still comes due.
   */
  describe("a read of only some accounts", () => {
    const ORGANIZATION_SETTINGS: CloudConnectionSettings = {
      provider: CloudProvider.AWS,
      projectId: PROJECT_ID.toString(),
      config: {
        authMethod: CloudConnectionAuthMethod.AwsRole,
        roleArn: "arn:aws:iam::123456789012:role/OneUptimeReadOnly-5f3a9c1e",
        readScope: CloudConnectionSetupScope.Organization,
      },
      secrets: {},
    };
    let readSpy: jest.SpyInstance;
    let scanSpy: jest.SpyInstance;

    beforeEach(() => {
      readSpy = jest
        .spyOn(AwsReader, "readAwsDataSecurity")
        .mockResolvedValue(readResult(true));
      jest
        .spyOn(DataSecurityDiscovery, "recordCloudReads")
        .mockResolvedValue(1);
      scanSpy = jest
        .spyOn(DataSecurityScanService, "create")
        .mockResolvedValue(new DataSecurityScan() as never);
    });

    function writtenScan(): DataSecurityScan {
      expect(scanSpy).toHaveBeenCalledTimes(1);
      return (scanSpy.mock.calls[0]![0] as CreateBy<DataSecurityScan>).data;
    }

    function accountsAsked(): unknown {
      expect(readSpy).toHaveBeenCalledTimes(1);
      return (readSpy.mock.calls[0]![1] as { accountIds?: unknown }).accountIds;
    }

    test("an organization connection reads only the accounts named, each once, in order, and its scan says which", async () => {
      connectionOf("configuration");
      settingsSpy.mockResolvedValue(ORGANIZATION_SETTINGS);

      await DataSecurityRunner.readConnection(PROJECT_ID, CONNECTION_ID, {
        accountIds: [" 222222222222", "111111111111", "111111111111", "nope"],
      });

      expect(accountsAsked()).toEqual(["111111111111", "222222222222"]);
      expect(writtenScan().accountScope).toEqual([
        "111111111111",
        "222222222222",
      ]);
      expect(writtenScan().status).toBe(DataSecurityScanStatus.Succeeded);
    });

    test("a read naming no account, or none an AWS account id, reads every account, and its scan names none", async () => {
      connectionOf("configuration");
      settingsSpy.mockResolvedValue(ORGANIZATION_SETTINGS);

      for (const accountIds of [undefined, [], ["", "not-an-account"]]) {
        readSpy.mockClear();
        scanSpy.mockClear();

        await DataSecurityRunner.readConnection(
          PROJECT_ID,
          CONNECTION_ID,
          accountIds === undefined ? undefined : { accountIds },
        );

        expect(accountsAsked()).toBeUndefined();
        expect(writtenScan().accountScope).toBeUndefined();
      }
    });

    test("a connection of one account is read whole whatever accounts are named: its scan names none", async () => {
      connectionOf("configuration");

      await DataSecurityRunner.readConnection(PROJECT_ID, CONNECTION_ID, {
        accountIds: ["111111111111"],
      });

      expect(readSpy).toHaveBeenCalledWith(SETTINGS, {
        projectId: PROJECT_ID,
        connectionId: CONNECTION_ID,
        connectedAccountIds: [],
        transport: expect.any(Function),
      });
      expect(accountsAsked()).toBeUndefined();
      expect(writtenScan().accountScope).toBeUndefined();
    });

    test("Azure and Google Cloud connections are read whole whatever accounts are named", async () => {
      const azureSpy: jest.SpyInstance = jest
        .spyOn(AzureReader, "readAzureDataSecurity")
        .mockResolvedValue(readResult(true));
      const gcpSpy: jest.SpyInstance = jest
        .spyOn(GcpReader, "readGcpDataSecurity")
        .mockResolvedValue(readResult(true));

      connectionOf("configuration", CloudProvider.Azure);
      await DataSecurityRunner.readConnection(PROJECT_ID, CONNECTION_ID, {
        accountIds: ["111111111111"],
      });
      connectionOf("configuration", CloudProvider.GCP);
      await DataSecurityRunner.readConnection(PROJECT_ID, CONNECTION_ID, {
        accountIds: ["111111111111"],
      });

      expect(azureSpy).toHaveBeenCalledTimes(1);
      expect(gcpSpy).toHaveBeenCalledTimes(1);
      expect(
        scanSpy.mock.calls.map((call: Array<unknown>): unknown => {
          return (call[0] as CreateBy<DataSecurityScan>).data.accountScope;
        }),
      ).toEqual([undefined, undefined]);
    });

    test("a read of some accounts that fails says which on its failed scan, so it counts for them alone", async () => {
      connectionOf("configuration");
      settingsSpy.mockResolvedValue(ORGANIZATION_SETTINGS);
      readSpy.mockRejectedValue(new Error("The role cannot be assumed."));

      await DataSecurityRunner.readConnection(PROJECT_ID, CONNECTION_ID, {
        accountIds: ["111111111111"],
      });

      expect(recordFailedSpy).toHaveBeenCalledWith({
        projectId: PROJECT_ID,
        cloudConnectionId: CONNECTION_ID,
        kind: DataSecurityScanKind.Configuration,
        startedAt: NOW,
        errorMessage: "The role cannot be assumed.",
        requestsMade: 0,
        accountScope: ["111111111111"],
      });
    });
  });

  /*
   * What a read cost the cloud account, kept on its scan (#12357): each
   * request the reader sends goes through the transport the read hands it,
   * and is counted there, answered or not.
   */
  describe("the requests a read sends, kept on its scan", () => {
    let fetchSpy: jest.SpyInstance;

    beforeEach(() => {
      fetchSpy = jest
        .spyOn(DataSourceHttpFetch, "fetch")
        .mockImplementation(async (): Promise<DataSourceHttpResponse> => {
          return { statusCode: 200, bodyText: "{}", bodyJson: {} };
        });
    });

    // A reader that sends `count` requests through the transport it is handed.
    function sending(
      count: number,
      then: () => CloudDataSecurityReadResult,
    ): (
      settings: CloudConnectionSettings,
      options: { transport?: CloudConnectorTransport | undefined },
    ) => Promise<CloudDataSecurityReadResult> {
      return async (
        _settings: CloudConnectionSettings,
        options: { transport?: CloudConnectorTransport | undefined },
      ): Promise<CloudDataSecurityReadResult> => {
        for (let index: number = 0; index < count; index++) {
          await options.transport!({
            method: "GET",
            url: `https://s3.eu-west-1.amazonaws.com/?request=${index}`,
          });
        }

        return then();
      };
    }

    test("a read's scan says how many requests it sent, and each went out", async () => {
      connectionOf("configuration");
      jest.spyOn(AwsReader, "readAwsDataSecurity").mockImplementation(
        sending(7, () => {
          return readResult(true);
        }) as never,
      );
      jest
        .spyOn(DataSecurityDiscovery, "recordCloudReads")
        .mockResolvedValue(1);
      const scanSpy: jest.SpyInstance = jest
        .spyOn(DataSecurityScanService, "create")
        .mockResolvedValue(new DataSecurityScan() as never);

      await DataSecurityRunner.readConnection(PROJECT_ID, CONNECTION_ID);

      expect(
        (scanSpy.mock.calls[0]![0] as CreateBy<DataSecurityScan>).data
          .requestsMade,
      ).toBe(7);
      expect(fetchSpy).toHaveBeenCalledTimes(7);
      expect((fetchSpy.mock.calls[6]![0] as { url: string }).url).toBe(
        "https://s3.eu-west-1.amazonaws.com/?request=6",
      );
    });

    test("each read counts its own requests", async () => {
      jest
        .spyOn(DataSecurityDiscovery, "recordCloudReads")
        .mockResolvedValue(1);
      const scanSpy: jest.SpyInstance = jest
        .spyOn(DataSecurityScanService, "create")
        .mockResolvedValue(new DataSecurityScan() as never);
      jest.spyOn(AzureReader, "readAzureDataSecurity").mockImplementation(
        sending(3, () => {
          return readResult(true);
        }) as never,
      );
      jest.spyOn(GcpReader, "readGcpDataSecurity").mockImplementation(
        sending(5, () => {
          return readResult(false);
        }) as never,
      );

      connectionOf("configuration", CloudProvider.Azure);
      await DataSecurityRunner.readConnection(PROJECT_ID, CONNECTION_ID);
      connectionOf("configuration", CloudProvider.GCP);
      await DataSecurityRunner.readConnection(PROJECT_ID, CONNECTION_ID);

      expect(
        scanSpy.mock.calls.map((call: Array<unknown>): unknown => {
          return (call[0] as CreateBy<DataSecurityScan>).data.requestsMade;
        }),
      ).toEqual([3, 5]);
    });

    test("a read that fails says how many requests it sent before it did", async () => {
      connectionOf("configuration");
      jest.spyOn(AwsReader, "readAwsDataSecurity").mockImplementation(
        sending(2, () => {
          throw new Error("The read ran out of time.");
        }) as never,
      );

      await DataSecurityRunner.readConnection(PROJECT_ID, CONNECTION_ID);

      expect(recordFailedSpy).toHaveBeenCalledWith(
        expect.objectContaining({
          errorMessage: "The read ran out of time.",
          requestsMade: 2,
        }),
      );
    });

    test("a request the cloud refuses is counted too", async () => {
      connectionOf("configuration");
      fetchSpy.mockRejectedValueOnce(new Error("socket hang up"));
      jest
        .spyOn(AwsReader, "readAwsDataSecurity")
        .mockImplementation(
          async (
            _settings: CloudConnectionSettings,
            options: { transport?: CloudConnectorTransport | undefined },
          ): Promise<CloudDataSecurityReadResult> => {
            await options.transport!({
              method: "GET",
              url: "https://sts.amazonaws.com/",
            }).catch(() => {
              return undefined;
            });
            await options.transport!({
              method: "GET",
              url: "https://sts.amazonaws.com/",
            });
            return readResult(true);
          },
        );
      jest
        .spyOn(DataSecurityDiscovery, "recordCloudReads")
        .mockResolvedValue(1);
      const scanSpy: jest.SpyInstance = jest
        .spyOn(DataSecurityScanService, "create")
        .mockResolvedValue(new DataSecurityScan() as never);

      await DataSecurityRunner.readConnection(PROJECT_ID, CONNECTION_ID);

      expect(
        (scanSpy.mock.calls[0]![0] as CreateBy<DataSecurityScan>).data
          .requestsMade,
      ).toBe(2);
    });

    test("a connection not read sends nothing and records nothing", async () => {
      connectionOf(undefined);

      await DataSecurityRunner.readConnection(PROJECT_ID, CONNECTION_ID);

      expect(fetchSpy).not.toHaveBeenCalled();
      expect(recordFailedSpy).not.toHaveBeenCalled();
    });
  });
});

describe("scanTelemetry", () => {
  const SERVICE_ID: ObjectID = new ObjectID(
    "55555555-5555-4555-8555-555555555555",
  );

  function telemetryResult(): ContentScanResult {
    return {
      ...emptyContentScanResult(),
      locations: [
        {
          location: "attributes.user.email",
          locationKind: DataStoreLocationKind.Attribute,
          classifications: [classification("email-address")],
        },
      ],
    };
  }

  test("each service's telemetry of a signal becomes a store, its findings recorded and marked scrubbed as the rules say", async () => {
    setting.telemetrySampleSize = 250;
    const scanSpy: jest.SpyInstance = jest
      .spyOn(TelemetryDataScanner, "scanProjectTelemetry")
      .mockResolvedValue([
        {
          serviceId: SERVICE_ID.toString(),
          serviceName: "checkout",
          kind: DataStoreKind.TelemetryLogs,
          result: telemetryResult(),
        },
        {
          serviceId: "not-a-service",
          kind: DataStoreKind.TelemetryTraces,
          result: telemetryResult(),
        },
      ]);
    const ensureSpy: jest.SpyInstance = jest
      .spyOn(DataSecurityDiscovery, "ensureTelemetryStore")
      .mockResolvedValue(STORE_ID);
    jest
      .spyOn(TelemetryScrubCoverage, "getScrubCoverage")
      .mockResolvedValue({ rules: [] });
    jest
      .spyOn(TelemetryScrubCoverage, "isFindingScrubbed")
      .mockImplementation(
        (_coverage: unknown, finding: { dataTypeId: string }): boolean => {
          return finding.dataTypeId === "email-address";
        },
      );
    const scrubbedNow: DataStoreFinding = new DataStoreFinding(
      ObjectID.generate(),
    );
    scrubbedNow.dataTypeId = "email-address";
    scrubbedNow.location = "attributes.user.email";
    scrubbedNow.isScrubbed = false;
    const unchanged: DataStoreFinding = new DataStoreFinding(
      ObjectID.generate(),
    );
    unchanged.dataTypeId = "phone-number";
    unchanged.location = "body";
    unchanged.isScrubbed = false;
    jest
      .spyOn(DataStoreFindingService, "findBy")
      .mockResolvedValue([scrubbedNow, unchanged] as never);
    const markSpy: jest.SpyInstance = jest
      .spyOn(DataStoreFindingService, "updateColumnsByIdWithoutHooks")
      .mockResolvedValue(undefined as never);

    await DataSecurityRunner.scanTelemetry(PROJECT_ID);

    const asked: { projectId: ObjectID; sampleSize: number; since: Date } =
      scanSpy.mock.calls[0]![0];

    expect(asked.projectId).toBe(PROJECT_ID);
    expect(asked.sampleSize).toBe(250);
    expect(asked.since).toEqual(new Date(NOW.getTime() - HOUR_IN_MS));
    expect(ensureSpy).toHaveBeenCalledTimes(1);
    expect(ensureSpy.mock.calls[0]![0]).toMatchObject({
      projectId: PROJECT_ID,
      serviceName: "checkout",
      kind: DataStoreKind.TelemetryLogs,
    });
    expect(recordScanSpy).toHaveBeenCalledTimes(1);
    expect(recordScanSpy.mock.calls[0]![0]).toMatchObject({
      projectId: PROJECT_ID,
      dataStoreId: STORE_ID,
      kind: DataSecurityScanKind.Telemetry,
      contentScanIntervalInHours: 1,
      keepMaskedSamples: true,
    });
    expect(markSpy).toHaveBeenCalledTimes(1);
    expect(markSpy).toHaveBeenCalledWith({
      id: scrubbedNow.id,
      data: { isScrubbed: true },
    });
  });

  /*
   * #9755: each service's metrics are read in turn from where the last scan
   * stopped, which its metrics store keeps (contentScanState).
   */
  test("each service's metrics go on in turn from where its metrics store says the last scan stopped", async () => {
    const other: ObjectID = new ObjectID(
      "66666666-6666-4666-8666-666666666666",
    );
    const storeOf: (serviceId: ObjectID, state: unknown) => DataStore = (
      serviceId: ObjectID,
      state: unknown,
    ): DataStore => {
      const store: DataStore = new DataStore(ObjectID.generate());
      store.serviceId = serviceId;
      store.contentScanState = state as JSONObject;
      return store;
    };
    const findSpy: jest.SpyInstance = jest
      .spyOn(DataStoreService, "findBy")
      .mockResolvedValue([
        storeOf(SERVICE_ID, {
          [TelemetryDataScanner.METRIC_ROTATION_CURSOR_STATE_KEY]: 123456,
          plaintextPasswordFields: [],
        }),
        // A store whose scans kept no place yet, and one whose state is not one.
        storeOf(other, { plaintextPasswordFields: [] }),
        storeOf(ObjectID.generate(), {
          [TelemetryDataScanner.METRIC_ROTATION_CURSOR_STATE_KEY]: "123",
        }),
      ] as never);
    const scanSpy: jest.SpyInstance = jest
      .spyOn(TelemetryDataScanner, "scanProjectTelemetry")
      .mockResolvedValue([]);

    await DataSecurityRunner.scanTelemetry(PROJECT_ID);

    expect(findSpy.mock.calls[0]![0]).toMatchObject({
      query: { projectId: PROJECT_ID, kind: DataStoreKind.TelemetryMetrics },
      select: { serviceId: true, contentScanState: true },
      props: { isRoot: true },
    });
    expect(scanSpy.mock.calls[0]![0].metricCursors).toEqual(
      new Map([[SERVICE_ID.toString().toLowerCase(), 123456]]),
    );
  });

  test("when the metrics stores cannot be read, every rotation starts again and the scan still runs", async () => {
    jest
      .spyOn(DataStoreService, "findBy")
      .mockRejectedValue(new Error("Postgres went away"));
    const warnSpy: jest.SpyInstance = jest
      .spyOn(logger, "warn")
      .mockImplementation((): void => {});
    const scanSpy: jest.SpyInstance = jest
      .spyOn(TelemetryDataScanner, "scanProjectTelemetry")
      .mockResolvedValue([]);

    await DataSecurityRunner.scanTelemetry(PROJECT_ID);

    expect(scanSpy).toHaveBeenCalledTimes(1);
    expect(scanSpy.mock.calls[0]![0].metricCursors).toEqual(new Map());
    expect(warnSpy).toHaveBeenCalledWith(
      `DataSecurity: could not read where project ${PROJECT_ID.toString()}'s metrics were read up to; each service's turn starts again:`,
    );
  });

  test("a project that turned telemetry scanning off reads nothing", async () => {
    setting.isTelemetryScanEnabled = false;
    const scanSpy: jest.SpyInstance = jest.spyOn(
      TelemetryDataScanner,
      "scanProjectTelemetry",
    );

    await DataSecurityRunner.scanTelemetry(PROJECT_ID);

    expect(scanSpy).not.toHaveBeenCalled();
  });

  test("a store that cannot be made is skipped; scrub rules that cannot be read leave findings as they were", async () => {
    jest.spyOn(TelemetryDataScanner, "scanProjectTelemetry").mockResolvedValue([
      {
        serviceId: SERVICE_ID.toString(),
        kind: DataStoreKind.TelemetryLogs,
        result: telemetryResult(),
      },
      {
        serviceId: ObjectID.generate().toString(),
        kind: DataStoreKind.TelemetryExceptions,
        result: telemetryResult(),
      },
    ]);
    jest
      .spyOn(DataSecurityDiscovery, "ensureTelemetryStore")
      .mockResolvedValueOnce(null)
      .mockResolvedValueOnce(STORE_ID);
    jest
      .spyOn(TelemetryScrubCoverage, "getScrubCoverage")
      .mockRejectedValue(new Error("Postgres went away"));
    const findSpy: jest.SpyInstance = jest.spyOn(
      DataStoreFindingService,
      "findBy",
    );

    await DataSecurityRunner.scanTelemetry(PROJECT_ID);

    expect(recordScanSpy).toHaveBeenCalledTimes(1);
    expect(errorSpy).toHaveBeenCalledWith(
      `DataSecurity: could not read the scrub rules of project ${PROJECT_ID.toString()}:`,
    );
    expect(findSpy).not.toHaveBeenCalled();
  });
});

/*
 * THE TELEMETRY SCAN HONOURS THE SWITCHES THAT TURN IT OFF (#8323, #8325).
 * It read every service of every project: a store's own Scan Content
 * switch did nothing, and a suspended project's telemetry was sampled like
 * any other. What makes the project's statement find no row (a project
 * not served, telemetry scanning off) is read condition by condition in
 * DataStoreContentScanSchedule's test and run against Postgres in
 * DataStoreProbeClaimPostgres's.
 */
describe("scanTelemetry: the switches that turn it off", () => {
  const SERVICE_ID: ObjectID = new ObjectID(
    "55555555-5555-4555-8555-555555555555",
  );
  const OTHER_SERVICE_ID: ObjectID = new ObjectID(
    "66666666-6666-4666-8666-666666666666",
  );
  const OTHER_STORE_ID: ObjectID = new ObjectID(
    "77777777-7777-4777-8777-777777777777",
  );

  let scanSpy: jest.SpyInstance;
  let ensureSpy: jest.SpyInstance;

  function resultOf(
    serviceId: ObjectID,
    kind: DataStoreKind,
  ): TelemetryDataScanner.TelemetryStoreScan {
    return {
      serviceId: serviceId.toString(),
      serviceName: "checkout",
      kind,
      result: emptyContentScanResult(),
    };
  }

  function switchedOff(serviceId: ObjectID, kind: DataStoreKind): JSONObject {
    return { storeKey: `telemetry:${serviceId.toString()}:${kind}`, kind };
  }

  function recordedStores(): Array<string> {
    return recordScanSpy.mock.calls.map((call: Array<unknown>): string => {
      return String((call[0] as { dataStoreId: ObjectID }).dataStoreId);
    });
  }

  beforeEach(() => {
    scanSpy = jest
      .spyOn(TelemetryDataScanner, "scanProjectTelemetry")
      .mockResolvedValue([
        resultOf(SERVICE_ID, DataStoreKind.TelemetryLogs),
        resultOf(OTHER_SERVICE_ID, DataStoreKind.TelemetryLogs),
      ]);
    ensureSpy = jest
      .spyOn(DataSecurityDiscovery, "ensureTelemetryStore")
      .mockImplementation(async (data: { serviceId: ObjectID }) => {
        return data.serviceId.toString() === SERVICE_ID.toString()
          ? STORE_ID
          : OTHER_STORE_ID;
      });
    jest
      .spyOn(TelemetryScrubCoverage, "getScrubCoverage")
      .mockResolvedValue({ rules: [] });
    jest.spyOn(DataStoreFindingService, "findBy").mockResolvedValue([]);
  });

  test("the normal case: the project is asked about first, then every service is read and written, none left out", async () => {
    await DataSecurityRunner.scanTelemetry(PROJECT_ID);

    const projectAsks: Array<Array<unknown>> = querySpy.mock.calls.filter(
      (call: Array<unknown>): boolean => {
        return call[0] === PROJECT_TELEMETRY_SCANNABLE_STATEMENT;
      },
    );

    expect(querySpy.mock.calls[0]![0]).toBe(
      PROJECT_TELEMETRY_SCANNABLE_STATEMENT,
    );
    expect(projectAsks[0]![1]).toEqual([
      PROJECT_ID.toString(),
      SubscriptionStatusUtil.getActiveSubscriptionStatuses(),
    ]);
    // Asked before reading, and again before writing.
    expect(projectAsks).toHaveLength(2);

    const offAsks: Array<Array<unknown>> = querySpy.mock.calls.filter(
      (call: Array<unknown>): boolean => {
        return call[0] === TELEMETRY_STORES_NOT_SCANNED_STATEMENT;
      },
    );

    expect(offAsks).toHaveLength(2);
    expect(offAsks[0]![1]).toEqual([
      PROJECT_ID.toString(),
      [...TELEMETRY_DATA_STORE_KINDS],
      MAX_TELEMETRY_STORES_NOT_SCANNED,
    ]);
    expect(
      (scanSpy.mock.calls[0]![0] as { ownersNotScanned: Map<string, unknown> })
        .ownersNotScanned.size,
    ).toBe(0);
    expect(recordedStores()).toEqual([
      STORE_ID.toString(),
      OTHER_STORE_ID.toString(),
    ]);
  });

  test("a project that is not served (suspended, blocked, a sample, deleted) or scans no telemetry: nothing is read, nothing made", async () => {
    projectTelemetryRows = (): Array<JSONObject> => {
      return [];
    };

    await DataSecurityRunner.scanTelemetry(PROJECT_ID);

    expect(scanSpy).not.toHaveBeenCalled();
    expect(
      DataSecuritySettingService.getOrCreateForProject,
    ).not.toHaveBeenCalled();
    expect(ensureSpy).not.toHaveBeenCalled();
    expect(recordScanSpy).not.toHaveBeenCalled();
  });

  test("a project whose telemetry scanning is off: nothing is read, even when the statement is not yet told", async () => {
    setting.isTelemetryScanEnabled = false;

    await DataSecurityRunner.scanTelemetry(PROJECT_ID);

    expect(scanSpy).not.toHaveBeenCalled();
    expect(recordScanSpy).not.toHaveBeenCalled();
  });

  test("a service whose store turned Scan Content off is handed to the read to leave out, by kind", async () => {
    telemetryOffRows = (): Array<JSONObject> => {
      return [
        switchedOff(SERVICE_ID, DataStoreKind.TelemetryLogs),
        switchedOff(OTHER_SERVICE_ID, DataStoreKind.TelemetrySessionReplays),
      ];
    };
    scanSpy.mockResolvedValue([
      resultOf(OTHER_SERVICE_ID, DataStoreKind.TelemetryLogs),
    ]);

    await DataSecurityRunner.scanTelemetry(PROJECT_ID);

    const notScanned: Map<DataStoreKind, Set<string>> = (
      scanSpy.mock.calls[0]![0] as {
        ownersNotScanned: Map<DataStoreKind, Set<string>>;
      }
    ).ownersNotScanned;

    expect(
      Array.from(notScanned.get(DataStoreKind.TelemetryLogs) || []),
    ).toEqual([SERVICE_ID.toString()]);
    expect(
      Array.from(notScanned.get(DataStoreKind.TelemetrySessionReplays) || []),
    ).toEqual([OTHER_SERVICE_ID.toString()]);
    expect(notScanned.has(DataStoreKind.TelemetryTraces)).toBe(false);
    // The other service's logs, whose store scans, are written.
    expect(recordedStores()).toEqual([OTHER_STORE_ID.toString()]);
  });

  test("a result for a switched-off store is never written, should a read return one", async () => {
    telemetryOffRows = (): Array<JSONObject> => {
      return [switchedOff(SERVICE_ID, DataStoreKind.TelemetryLogs)];
    };

    await DataSecurityRunner.scanTelemetry(PROJECT_ID);

    expect(ensureSpy).toHaveBeenCalledTimes(1);
    expect(recordedStores()).toEqual([OTHER_STORE_ID.toString()]);
  });

  test("only that kind of the service is left out: its other stores are written", async () => {
    telemetryOffRows = (): Array<JSONObject> => {
      return [switchedOff(SERVICE_ID, DataStoreKind.TelemetryLogs)];
    };
    scanSpy.mockResolvedValue([
      resultOf(SERVICE_ID, DataStoreKind.TelemetryLogs),
      resultOf(SERVICE_ID, DataStoreKind.TelemetryTraces),
    ]);

    await DataSecurityRunner.scanTelemetry(PROJECT_ID);

    expect(recordScanSpy).toHaveBeenCalledTimes(1);
    expect(ensureSpy.mock.calls[0]![0]).toMatchObject({
      kind: DataStoreKind.TelemetryTraces,
    });
  });

  test("a store's switch turned off while the scan read: what it read of that service is not written", async () => {
    let asked: number = 0;
    telemetryOffRows = (): Array<JSONObject> => {
      asked++;
      return asked === 1
        ? []
        : [switchedOff(SERVICE_ID, DataStoreKind.TelemetryLogs)];
    };

    await DataSecurityRunner.scanTelemetry(PROJECT_ID);

    expect(asked).toBe(2);
    expect(recordedStores()).toEqual([OTHER_STORE_ID.toString()]);
  });

  test("the project suspended, or its telemetry scanning turned off, while the scan read: nothing is written", async () => {
    let asked: number = 0;
    projectTelemetryRows = (): Array<JSONObject> => {
      asked++;
      return asked === 1 ? [{ _id: PROJECT_ID.toString() }] : [];
    };

    await DataSecurityRunner.scanTelemetry(PROJECT_ID);

    expect(scanSpy).toHaveBeenCalledTimes(1);
    expect(ensureSpy).not.toHaveBeenCalled();
    expect(recordScanSpy).not.toHaveBeenCalled();
  });

  test("which stores turned scanning off cannot be read: nothing is read, rather than one a person turned off", async () => {
    telemetryOffRows = (): Array<JSONObject> => {
      throw new Error("Postgres went away");
    };

    await DataSecurityRunner.scanTelemetry(PROJECT_ID);

    expect(scanSpy).not.toHaveBeenCalled();
    expect(recordScanSpy).not.toHaveBeenCalled();
    expect(errorSpy).toHaveBeenCalledWith(
      `DataSecurity: could not read which telemetry stores of project ${PROJECT_ID.toString()} turned content scanning off; its telemetry is not scanned this time:`,
    );
  });

  test("they cannot be read again before writing: nothing is written", async () => {
    let asked: number = 0;
    telemetryOffRows = (): Array<JSONObject> => {
      asked++;

      if (asked > 1) {
        throw new Error("Postgres went away");
      }

      return [];
    };

    await DataSecurityRunner.scanTelemetry(PROJECT_ID);

    expect(scanSpy).toHaveBeenCalledTimes(1);
    expect(recordScanSpy).not.toHaveBeenCalled();
  });

  test("more switched-off stores than one read takes: nothing is read, as the scan cannot tell which to leave out", async () => {
    telemetryOffRows = (): Array<JSONObject> => {
      return Array.from(
        { length: MAX_TELEMETRY_STORES_NOT_SCANNED },
        (): JSONObject => {
          return switchedOff(ObjectID.generate(), DataStoreKind.TelemetryLogs);
        },
      );
    };

    await DataSecurityRunner.scanTelemetry(PROJECT_ID);

    expect(scanSpy).not.toHaveBeenCalled();
    expect(recordScanSpy).not.toHaveBeenCalled();
  });

  test("a scan that found nothing asks nothing more and writes nothing", async () => {
    scanSpy.mockResolvedValue([]);

    await DataSecurityRunner.scanTelemetry(PROJECT_ID);

    expect(
      querySpy.mock.calls.filter((call: Array<unknown>): boolean => {
        return call[0] === TELEMETRY_STORES_NOT_SCANNED_STATEMENT;
      }),
    ).toHaveLength(1);
    expect(recordScanSpy).not.toHaveBeenCalled();
  });
});

/*
 * A search cluster you run (#11140): read over its HTTP API, every request
 * guarded as a data source's is - never through the database guard, which
 * reads a driver's hosts - and asked how exposed it is from where the
 * workers run: over the internet on OneUptime Cloud, inside a network on a
 * OneUptime someone hosts.
 */
describe("scanStore: a search cluster you run", () => {
  test.each([DataStoreKind.Elasticsearch, DataStoreKind.OpenSearch])(
    "%s is read over its HTTP API, and what it found - its posture with it - is written",
    async (kind: DataStoreKind) => {
      const searchSpy: jest.SpyInstance = jest
        .spyOn(SearchStoreSampler, "sampleSearchStore")
        .mockImplementation(async (): Promise<ContentScanResult> => {
          return {
            ...emptyContentScanResult(),
            objectsRead: 2,
            posture: {
              readAt: NOW.toISOString(),
              readFrom: DataStorePostureReadFrom.Network,
              anonymousRead: false,
            },
          };
        });

      storeOf({
        kind,
        connectionString: "https://reader:x@search.internal:9200",
      });

      await DataSecurityRunner.scanStore(PROJECT_ID, STORE_ID);

      expect(searchSpy).toHaveBeenCalledTimes(1);

      const [store, , context] = searchSpy.mock.calls[0] as [
        { kind: string; connectionString: string },
        unknown,
        SearchSamplerContext,
      ];

      expect(store).toEqual({
        kind,
        connectionString: "https://reader:x@search.internal:9200",
      });
      expect(typeof context.transport).toBe("function");
      expect(context.readFrom).toBe(
        IsBillingEnabled
          ? DataStorePostureReadFrom.Internet
          : DataStorePostureReadFrom.Network,
      );
      expect(sampleDatabaseSpy).not.toHaveBeenCalled();
      expect(
        DatabaseConnectionGuard.assertDatabaseConnectionAllowed,
      ).not.toHaveBeenCalled();
      expect(recordScanSpy).toHaveBeenCalledTimes(1);
      expect(
        (
          (recordScanSpy.mock.calls[0]![0] as { result: ContentScanResult })
            .result.posture as JSONObject
        )["anonymousRead"],
      ).toBe(false);
    },
  );

  test("without a connection string: skipped, saying what it needs", async () => {
    const searchSpy: jest.SpyInstance = jest.spyOn(
      SearchStoreSampler,
      "sampleSearchStore",
    );

    storeOf({ kind: DataStoreKind.Elasticsearch });

    await DataSecurityRunner.scanStore(PROJECT_ID, STORE_ID);

    expect(searchSpy).not.toHaveBeenCalled();
    expect(skippedWith()["errorMessage"]).toBe(
      "Content scanning needs the connection's content permission, or a connection string for a store you run.",
    );
  });

  test("a cluster that cannot be reached is a failed scan with its reason", async () => {
    jest
      .spyOn(SearchStoreSampler, "sampleSearchStore")
      .mockRejectedValue(
        new Error("Could not connect to the cluster: Connection Refused."),
      );

    storeOf({
      kind: DataStoreKind.OpenSearch,
      connectionString: "https://reader:x@search.internal:9200",
    });

    await DataSecurityRunner.scanStore(PROJECT_ID, STORE_ID);

    expect(recordFailedSpy).toHaveBeenCalledTimes(1);
    expect(
      (recordFailedSpy.mock.calls[0]![0] as { errorMessage: string })
        .errorMessage,
    ).toBe("Could not connect to the cluster: Connection Refused.");
    expect(recordScanSpy).not.toHaveBeenCalled();
  });
});
