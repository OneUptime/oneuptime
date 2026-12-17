import CloudAccount from "../../../Models/DatabaseModels/CloudAccount";
import TrialFeatureGate from "../Billing/TrialFeatureGate";
import CloudConnection from "../../../Models/DatabaseModels/CloudConnection";
import DataStore from "../../../Models/DatabaseModels/DataStore";
import DataSecurityCustomDataType from "../../../Models/DatabaseModels/DataSecurityCustomDataType";
import DataSecurityScan from "../../../Models/DatabaseModels/DataSecurityScan";
import DataSecuritySetting from "../../../Models/DatabaseModels/DataSecuritySetting";
import CloudAccountService from "../../Services/CloudAccountService";
import CloudConnectionService from "../../Services/CloudConnectionService";
import DataStoreFindingService from "../../Services/DataStoreFindingService";
import DataStoreService from "../../Services/DataStoreService";
import DataSecurityCustomDataTypeService from "../../Services/DataSecurityCustomDataTypeService";
import DataSecurityScanService from "../../Services/DataSecurityScanService";
import DataSecuritySettingService from "../../Services/DataSecuritySettingService";
import ChangeEventService from "../../Services/ChangeEventService";
import { EncryptionSecret, IsBillingEnabled } from "../../EnvironmentConfig";
import { SubscriptionStatusUtil } from "../../../Types/Billing/SubscriptionStatus";
import {
  CloudConnectionSettings,
  CloudConnectorTransport,
} from "../CloudConnection/CloudConnectorTypes";
import DataSourceHttpFetch, {
  DataSourceHttpRequest,
  DataSourceHttpResponse,
} from "../DataSource/HttpFetch";
import {
  getAwsReadAccountScope,
  readAwsDataSecurity,
  createAwsObjectStoreReader,
} from "./Cloud/Aws/AwsDataSecurityReader";
import { isAccountId } from "./Cloud/Aws/AwsPolicyGrammar";
import {
  createAzureBlobObjectStoreReader,
  listAzureBlobContainers,
  readAzureDataSecurity,
} from "./Cloud/Azure/AzureDataSecurityReader";
import {
  createGcsObjectStoreReader,
  readBigQuerySample,
  readGcpDataSecurity,
} from "./Cloud/Gcp/GcpDataSecurityReader";
import {
  CloudDataSecurityReadResult,
  ObjectStoreReader,
} from "./Cloud/DataSecurityCloudTypes";
import {
  capObjectStoreState,
  MAX_STATE_ENTRIES,
  sampleObjectStore,
} from "./Content/ObjectStoreSampler";
import { DatabaseConnection, sampleDatabase } from "./Content/DatabaseSampler";
import { sampleSearchStore } from "./Content/SearchStoreSampler";
import {
  createSearchTransport,
  getWorkersPostureReadFrom,
} from "./Content/SearchStoreHttp";
import { assertDatabaseConnectionAllowed } from "../DataObservability/DatabaseConnectionGuard";
import DataSecurityDiscovery from "./DataSecurityDiscovery";
import {
  DECLARED_STORE_DISCOVERED_FROM,
  SWEEP_STORE_SOURCES,
} from "./DataStoreSources";
import {
  DataSecurityConnectionRead,
  queueDataStoreOwnerProposals,
} from "./DataSecurityJobs";
import DataSecurityFindingWriter, {
  CustomDataTypeSummary,
  DataSecurityScanKind,
  DataSecurityScanStatus,
} from "./DataSecurityFindingWriter";
import {
  ContentScanOptions,
  ContentScanResult,
  DataStoreLocationKind,
  emptyContentScanResult,
  LocationFindings,
  MAX_UNPLACED_FIELDS_PER_SCAN,
} from "./DataSecurityScanTypes";
import { buildFingerprint, deriveFingerprintKey } from "./Fingerprint";
import {
  CONTENT_STORE_KEY,
  createModelScanContext,
  getModelWarnings,
  recognizeFields,
} from "./Model/ModelScan";
import { ModelRecognitions } from "../../../Utils/DataSecurity/Model/RecognizedEntity";
import {
  ModelTurnTracker,
  readModelResumeAt,
  rotateForModel,
  withModelResumeAt,
} from "./Model/ModelTurns";
import {
  claimDueDataStoresForWorkers,
  isDataStoreContentScannableByWorkers,
} from "./DataSecurityWorkerClaim";
import {
  getTelemetryOwnersNotScanned,
  getTelemetryProjectScannableSql,
  isProjectTelemetryScannable,
  isTelemetryOwnerNotScanned,
} from "./DataSecurityTelemetryScanRule";
import { ClaimedDataStore } from "./DataSecurityProbeClaim";
import {
  readMetricRotationCursor,
  scanProjectTelemetry,
  TelemetryOwnersNotScanned,
} from "./Telemetry/TelemetryDataScanner";
import {
  getScrubCoverage,
  isFindingScrubbed,
  readFoundByOf,
  ScrubCoverage,
} from "./Telemetry/TelemetryScrubCoverage";
import logger from "../Logger";
import { SQL, Statement } from "../AnalyticsDatabase/Statement";
import {
  getQuerySettings,
  INTERACTIVE_READ_TIME_LIMIT,
} from "../AnalyticsDatabase/QuerySettingsHelper";
import { getClickhouseDatabaseName } from "../AnalyticsDatabase/ClusterConfig";
import { Results } from "../../Services/AnalyticsDatabaseService";
import QueryHelper from "../../Types/Database/QueryHelper";
import AnalyticsTableName from "../../../Types/AnalyticsDatabase/AnalyticsTableName";
import TableColumnType from "../../../Types/AnalyticsDatabase/TableColumnType";
import Includes from "../../../Types/BaseDatabase/Includes";
import LIMIT_MAX from "../../../Types/Database/LimitMax";
import { CloudProvider } from "../../../Types/Cloud/CloudPlatform";
import {
  CLOUD_CONNECTION_DATA_SECURITY_LEVELS,
  CloudConnectionDataSecurityLevel,
  DATA_SECURITY_FIELD_KEY,
  getCloudConnectionDataSecurityLevel,
} from "../../../Types/CloudConnection/CloudConnectionCatalog";
import OneUptimeDate from "../../../Types/Date";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import {
  DATA_STORE_KINDS,
  DataStoreKind,
  DataStoreKindInfo,
  DataStoreProvider,
  getDataStoreKindInfo,
  isSearchEngineDataStoreKind,
  TELEMETRY_DATA_STORE_KINDS,
} from "../../../Types/DataSecurity/DataStoreKind";
import EntityType from "../../../Types/Telemetry/EntityType";
import {
  compileCustomDataType,
  customDataTypeId,
  CustomDataTypeValidator,
} from "../../../Utils/DataSecurity/CustomDataTypeDetector";
import FieldCollector, {
  CollectedField,
} from "../../../Utils/DataSecurity/FieldCollector";
import {
  classifyField,
  FieldClassification,
} from "../../../Utils/DataSecurity/FieldClassifier";
import { BUILT_IN_DETECTORS } from "../../../Utils/DataSecurity/Detectors/Index";
import {
  countShadowField,
  mergeShadowCounts,
  ShadowCounts,
} from "../../../Utils/DataSecurity/ShadowCount";
import { ScanDetector } from "../../../Utils/DataSecurity/TextScanner";
import {
  describeUnplacedField,
  MAX_UNPLACED_LOCATION_LENGTH,
  UnplacedField,
} from "../../../Utils/DataSecurity/UnplacedFields";
import DataTypeProving from "./DataTypeProving";
import {
  ChangeEventAttribute,
  ChangeEventSource,
  ChangeEventStatus,
} from "../../../Utils/Telemetry/ChangeEventFields";
import { ResponseJSON } from "@clickhouse/client";

/*
 * THE WORK THE DATA SECURITY JOBS DO, ONE PROJECT, CONNECTION OR STORE AT A
 * TIME.
 *
 * The Workers' jobs (Jobs/DataSecurity/*) are thin: they decide what is
 * due and call these. Each turn reads within the project's limits
 * (DataSecuritySetting), writes what it found through the discovery and
 * finding writers, and queues the project's evaluation; nothing here
 * decides an issue.
 *
 * What may be read is the cloud connection's own decision: its
 * `dataSecurity` setting says whether the role was granted the
 * configuration reads, and the content reads on top. Without the content
 * grant a bucket is checked, never sampled.
 */

// How long a content or configuration turn may run.
export const DATA_SECURITY_TURN_TIME_LIMIT_IN_MS: number = 8 * 60 * 1000;

// How often a connection's configuration is read when nothing changed.
export const CONFIGURATION_READ_INTERVAL_IN_HOURS: number = 24;

/*
 * The least time between a connection's last read and the next one a
 * change makes due (#12357). A change to one of its accounts' stores makes
 * the read due once the last read is this old; one seen sooner waits for
 * it, and is read then, as every change after the last read counts. An
 * account whose pipelines change its buckets and databases all day is
 * read every 3 hours at most, not every hour.
 */
export const POSTURE_CHANGE_READ_INTERVAL_IN_HOURS: number = 3;

// The most accounts one look at the change log reads changes of.
export const MAX_CHANGED_ACCOUNTS_READ: number = 10000;

/*
 * When each connection's last configuration read since $2 started: a row
 * per connection, however many reads the day holds. The day's reads were
 * listed whole and cut at LIMIT_MAX, in no order, and a connection whose
 * reads fell past the cut looked unread, and was read again (#12357).
 *
 * A read of every account of the connection is its row with no accountId.
 * A read of only some (DataSecurityScan.accountScope, #12625) is a row for
 * each account it read, by connection and account, and no full read: the
 * day's full read still comes due. A scope that is empty, or not a list,
 * reads as a full read; neither is ever written.
 */
export const LAST_CONFIGURATION_READS_STATEMENT: string = `SELECT "scan"."cloudConnectionId", "account"."accountId", MAX("scan"."startedAt") AS "lastReadAt" FROM "DataSecurityScan" AS "scan" LEFT JOIN LATERAL jsonb_array_elements_text(CASE WHEN jsonb_typeof("scan"."accountScope") = 'array' THEN "scan"."accountScope" END) AS "account"("accountId") ON TRUE WHERE "scan"."kind" = $1 AND "scan"."startedAt" >= $2 AND "scan"."cloudConnectionId" IS NOT NULL AND "scan"."deletedAt" IS NULL GROUP BY "scan"."cloudConnectionId", "account"."accountId"`;

// The most containers of one Azure storage account one scan samples.
const MAX_CONTAINERS_PER_ACCOUNT: number = 10;

// Where a storage account's state keeps each of its containers' (sampleStorageAccount).
export const CONTAINER_STATES_KEY: string = "containers";

// Each container's state as an account's last scan kept it, by container.
export function readContainerStates(state: JSONObject | undefined): JSONObject {
  const containers: unknown = state?.[CONTAINER_STATES_KEY];

  return containers &&
    typeof containers === "object" &&
    !Array.isArray(containers)
    ? (containers as JSONObject)
    : {};
}

/*
 * Cloud audit operations that change a store's exposure, encryption or
 * sharing: one of them makes the connection's next read due at once. By
 * the names the activity log records them under: a bucket's public access
 * block is PutBucketPublicAccessBlock and DeleteBucketPublicAccessBlock in
 * CloudTrail, not S3's API names PutPublicAccessBlock and
 * DeletePublicAccessBlock.
 */
export const POSTURE_CHANGING_OPERATIONS: ReadonlyArray<string> = [
  "s3:PutBucketPolicy",
  "s3:DeleteBucketPolicy",
  "s3:PutBucketAcl",
  "s3:PutObjectAcl",
  "s3:PutBucketPublicAccessBlock",
  "s3:DeleteBucketPublicAccessBlock",
  "s3:PutAccountPublicAccessBlock",
  "s3:DeleteAccountPublicAccessBlock",
  "s3:PutBucketEncryption",
  "s3:DeleteBucketEncryption",
  "s3:PutBucketVersioning",
  "s3:PutBucketLogging",
  "s3:PutBucketReplication",
  "s3:CreateBucket",
  "s3:DeleteBucket",
  "rds:ModifyDBInstance",
  "rds:ModifyDBCluster",
  "rds:ModifyDBSnapshotAttribute",
  "rds:ModifyDBClusterSnapshotAttribute",
  "rds:CreateDBInstance",
  "rds:CopyDBSnapshot",
  "rds:StartExportTask",
  "dynamodb:UpdateContinuousBackups",
  "dynamodb:UpdateTable",
  "redshift:ModifyCluster",
  "es:UpdateDomainConfig",
];

// One account's newest change that makes a read due (buildPostureChangesStatement).
export interface AccountPostureChange {
  projectId: string;
  provider: string;
  accountId: string;
  changedAt: Date;
}

/*
 * The accounts whose stores changed since `since` in a way that makes a
 * data-security read due (#12357): a row per project, cloud and account,
 * with its newest such change. A change counts when the cloud's own
 * activity log recorded it, it is one of POSTURE_CHANGING_OPERATIONS and
 * it did not fail - a refused call changes nothing - and a DynamoDB
 * UpdateTable only when it changed what a read reads of the table
 * (oneuptime.cloud.changes_posture is not "false"): auto scaling calls it
 * all day to move throughput. The change log is the project's first sort
 * key and time its second, so this reads one day of it.
 */
export function buildPostureChangesStatement(since: Date): Statement {
  const text: (value: string) => { type: TableColumnType; value: string } = (
    value: string,
  ) => {
    return { type: TableColumnType.Text, value };
  };

  const statement: Statement = SQL`SELECT projectId, attributes[${text(
    ChangeEventAttribute.CloudProvider,
  )}] AS cloudProvider, attributes[${text(
    ChangeEventAttribute.CloudAccountId,
  )}] AS cloudAccountId, toUnixTimestamp64Milli(max(time)) AS changedAtInMs FROM `;
  statement.append(
    `${getClickhouseDatabaseName()}.${AnalyticsTableName.ChangeEvent}`,
  );
  statement.append(
    SQL` WHERE time >= ${{
      type: TableColumnType.DateTime64,
      value: since,
    }} AND attributes[${text(ChangeEventAttribute.Source)}] = ${text(
      ChangeEventSource.Cloud,
    )} AND attributes[${text(ChangeEventAttribute.CloudOperation)}] IN (${{
      type: TableColumnType.Text,
      value: new Includes([...POSTURE_CHANGING_OPERATIONS]),
    }}) AND attributes[${text(ChangeEventAttribute.Status)}] != ${text(
      ChangeEventStatus.Failed,
    )} AND attributes[${text(
      ChangeEventAttribute.CloudChangesPosture,
    )}] != ${text("false")} AND retentionDate >= now() GROUP BY projectId, cloudProvider, cloudAccountId LIMIT ${{
      type: TableColumnType.Number,
      value: MAX_CHANGED_ACCOUNTS_READ,
    }}`,
  );
  statement.append(getQuerySettings({ ...INTERACTIVE_READ_TIME_LIMIT }));

  return statement;
}

// A transport that counts what it sends (countRequests).
export interface CountedTransport {
  transport: CloudConnectorTransport;
  count: () => number;
}

/*
 * A transport that counts the requests it hands on, answered or not: what
 * a configuration read cost the cloud account, kept on its scan
 * (DataSecurityScan.requestsMade, #12357). Every reader sends every call
 * through the transport it is given, its sign-in included.
 */
export function countRequests(send: CloudConnectorTransport): CountedTransport {
  let sent: number = 0;

  return {
    transport: (
      request: DataSourceHttpRequest,
    ): Promise<DataSourceHttpResponse> => {
      sent++;
      return send(request);
    },
    count: (): number => {
      return sent;
    },
  };
}

// The key an account is known by across the change log and CloudAccount.
function accountKeyOf(data: {
  projectId: string;
  provider: string;
  accountId: string;
}): string {
  return [data.projectId, data.provider, data.accountId.trim()]
    .join("|")
    .toLowerCase();
}

// The key a connection's account is known by across its reads and its changes.
function connectionAccountKeyOf(
  cloudConnectionId: string,
  accountId: string,
): string {
  return `${cloudConnectionId}|${accountId.trim()}`.toLowerCase();
}

// Each connection's configuration reads since a time (LAST_CONFIGURATION_READS_STATEMENT).
interface ConnectionReads {
  // When its last read of every account started, by connection id.
  fullReadAt: Map<string, Date>;
  // When each account's last read of only some accounts started, by connectionAccountKeyOf.
  accountReadAt: Map<string, Date>;
}

// What the connection's setup granted Data Security: off until someone opts in.
export function getConnectionDataSecurityLevel(
  config: JSONObject | undefined,
): CloudConnectionDataSecurityLevel {
  return getCloudConnectionDataSecurityLevel(
    config ? config[DATA_SECURITY_FIELD_KEY] : undefined,
  );
}

/*
 * The project's own key for fingerprints: two projects' never compare. The
 * one derivation every scan uses - a worker's here, and a probe's, which is
 * handed it with its work (ProbeIngest/DataSecurity) - so a store a probe
 * scanned and one a worker scanned compare like any two stores.
 */
export function getFingerprintKey(projectId: ObjectID): string {
  return deriveFingerprintKey(
    EncryptionSecret.toString(),
    projectId.toString(),
  );
}

interface ScanSetup {
  setting: DataSecuritySetting;
  options: ContentScanOptions;
  customTypes: Map<string, CustomDataTypeSummary>;
}

/*
 * The most projects one statement of a schedule's project list returns:
 * discovery's (#12346), and the telemetry scan's, the evaluation's and
 * OneUptime AI's runs' (#12149).
 */
export const DISCOVERY_PROJECTS_PAGE_SIZE: number = 1000;

// Before every id: where a schedule's project list, and the due read's connections, start.
const FIRST_PROJECT_ID: string = "00000000-0000-0000-0000-000000000000";

/*
 * The most cloud connections one statement of the due read returns
 * (#12626).
 */
export const DATA_SECURITY_CONNECTIONS_PAGE_SIZE: number = 1000;

// The levels a connection reads data stores at: every one but off.
const DATA_SECURITY_ON_LEVELS: Array<string> =
  CLOUD_CONNECTION_DATA_SECURITY_LEVELS.filter(
    (level: CloudConnectionDataSecurityLevel): boolean => {
      return level !== "off";
    },
  );

/*
 * The enabled cloud connections Data Security is on for, after
 * `afterConnectionId`, in id order (#12626). Their level is read in the
 * statement, as getConnectionDataSecurityLevel reads it - the `dataSecurity`
 * key of their config, off unless it is one of the levels - so one with
 * Data Security off, which is every connection nobody opted in, takes no
 * place in a page, and no connection's config is loaded to tell.
 */
export function buildDataSecurityConnectionsStatement(data: {
  afterConnectionId: string;
  limit: number;
}): { sql: string; params: Array<unknown> } {
  return {
    sql: `SELECT c."_id"::text AS "cloudConnectionId", c."projectId"::text AS "projectId", c."provider" AS "provider"
FROM "CloudConnection" c
WHERE c."deletedAt" IS NULL
  AND c."isEnabled" = true
  AND c."projectId" IS NOT NULL
  AND c."config" ->> $3 = ANY($4::text[])
  AND c."_id" > $1::uuid
ORDER BY c."_id" ASC
LIMIT $2`,
    params: [
      data.afterConnectionId,
      Math.max(1, Math.floor(data.limit)),
      DATA_SECURITY_FIELD_KEY,
      DATA_SECURITY_ON_LEVELS,
    ],
  };
}

// The cloud inventory types discovery reads as stores.
const DISCOVERY_CLOUD_RESOURCE_TYPES: Array<string> = DATA_STORE_KINDS.map(
  (info: DataStoreKindInfo): string | undefined => {
    return info.cloudResourceType;
  },
).filter((type: string | undefined): type is string => {
  return Boolean(type);
});

// The kinds of every store but a service's telemetry, which no sweep keeps.
const DISCOVERY_STORE_KINDS: Array<string> = DATA_STORE_KINDS.map(
  (info: DataStoreKindInfo): string => {
    return info.kind;
  },
).filter((kind: string): boolean => {
  return !TELEMETRY_DATA_STORE_KINDS.includes(kind as DataStoreKind);
});

/*
 * Where a store discovery keeps comes from: a sweep, which archives it once
 * its source no longer lists it, or OneUptime, which archives it once the
 * project holds no such data (DataStoreSources).
 */
const DISCOVERY_KEPT_STORE_SOURCES: Array<string> = [
  ...SWEEP_STORE_SOURCES,
  DECLARED_STORE_DISCOVERED_FROM,
];

/*
 * The projects discovery has something to do for, after `afterProjectId`,
 * in id order (#12346):
 *
 *  - one with a store source: a cloud connection, a data-store resource in
 *    its cloud inventory, a database server, a database on its service map;
 *  - one with a store a sweep keeps, or OneUptime declares, still listed:
 *    it is archived once its source, or its data, is gone;
 *  - one whose Security Events reads something - a connection, a log or
 *    telemetry source, a cloud connection's audit trail, or a detection
 *    rule, which Security Events' setup tests with events of its own - or
 *    whose devices report network flows, so the stores OneUptime keeps for
 *    its security are declared without anyone opening Data Security first
 *    (#10398).
 *
 * A project that only sends telemetry is not one: the telemetry scan makes
 * its stores. Each EXISTS is one probe of an index that leads with the
 * project, cheapest first.
 */
export function buildDiscoveryProjectsStatement(data: {
  afterProjectId: string;
  limit: number;
}): { sql: string; params: Array<unknown> } {
  const isLive: string = `"projectId" = p."_id" AND "deletedAt" IS NULL`;

  return {
    sql: `SELECT p."_id"::text AS "projectId"
FROM "Project" p
WHERE p."deletedAt" IS NULL
  AND p."_id" > $1::uuid
  AND (
    EXISTS (SELECT 1 FROM "CloudConnection" WHERE ${isLive})
    OR EXISTS (SELECT 1 FROM "DatabaseServer" WHERE ${isLive})
    OR EXISTS (SELECT 1 FROM "SecurityEventConnection" WHERE ${isLive})
    OR EXISTS (SELECT 1 FROM "SecurityLogSource" WHERE ${isLive})
    OR EXISTS (SELECT 1 FROM "SecurityTelemetrySource" WHERE ${isLive})
    OR EXISTS (SELECT 1 FROM "DetectionRule" WHERE ${isLive})
    OR EXISTS (SELECT 1 FROM "NetworkDevice" WHERE ${isLive})
    OR EXISTS (
      SELECT 1 FROM "InventoryItem"
      WHERE ${isLive} AND "entityType" = $3 AND "isArchived" = false
    )
    OR EXISTS (
      SELECT 1 FROM "DataStore"
      WHERE ${isLive} AND "kind" = ANY($4::text[]) AND "isArchived" = false
        AND "discoveredFrom" = ANY($5::text[])
    )
    OR EXISTS (
      SELECT 1 FROM "CloudResource"
      WHERE ${isLive} AND "isArchived" = false
        AND "cloudResourceType" = ANY($6::text[])
    )
  )
ORDER BY p."_id" ASC
LIMIT $2`,
    params: [
      data.afterProjectId,
      Math.max(1, Math.floor(data.limit)),
      EntityType.Database,
      DISCOVERY_STORE_KINDS,
      DISCOVERY_KEPT_STORE_SOURCES,
      DISCOVERY_CLOUD_RESOURCE_TYPES,
    ],
  };
}

// One page of a schedule's project list: the projects after `afterProjectId`, in id order.
export interface ProjectsPage {
  afterProjectId: string;
  limit: number;
}

export interface ProjectsStatement {
  sql: string;
  params: Array<unknown>;
}

/*
 * How recently a project must have sent telemetry for the hourly telemetry
 * scan to be queued for it (#12149). The scan reads the last hour, and a
 * service's or a RUM application's last seen time is written while its
 * telemetry arrives - a service's about once a minute
 * (ServiceService.updateLastSeen), a RUM application's at most about five
 * minutes behind - so the hour, and ten minutes to spare.
 */
export const TELEMETRY_SCAN_SEEN_WITHIN_IN_MINUTES: number = 70;

/*
 * The projects the hourly telemetry scan is queued for, after
 * `afterProjectId`, in id order (#12149): served and scanning telemetry -
 * on unless their Data Security settings say otherwise - as the scan
 * itself asks (DataSecurityTelemetryScanRule), with a service or a RUM
 * application seen since $4. A project that sent nothing in the hour the
 * scan reads has nothing for it to read. $3 the served subscription
 * statuses.
 */
export function buildTelemetryScanProjectsStatement(
  data: ProjectsPage & { seenSince: Date },
): ProjectsStatement {
  const isSeen: string = `"projectId" = p."_id" AND "deletedAt" IS NULL AND "lastSeenAt" >= $4::timestamptz`;

  return {
    sql: `SELECT p."_id"::text AS "projectId"
FROM "Project" p
LEFT JOIN "DataSecuritySetting" s
  ON s."projectId" = p."_id" AND s."deletedAt" IS NULL
WHERE p."_id" > $1::uuid
  AND ${getTelemetryProjectScannableSql({ statusesParameter: "$3" })}
  AND (
    EXISTS (SELECT 1 FROM "Service" WHERE ${isSeen})
    OR EXISTS (SELECT 1 FROM "RumApplication" WHERE ${isSeen})
  )
ORDER BY p."_id" ASC
LIMIT $2`,
    params: [
      data.afterProjectId,
      Math.max(1, Math.floor(data.limit)),
      SubscriptionStatusUtil.getActiveSubscriptionStatuses(),
      data.seenSince,
    ],
  };
}

/*
 * The projects the daily evaluation is queued for, after `afterProjectId`,
 * in id order (#12149): with a store it evaluates - not archived, as
 * DataSecurityEvaluator reads them - and checks not switched off in their
 * Data Security settings. The evaluation does nothing else for a project.
 */
export function buildEvaluationProjectsStatement(
  data: ProjectsPage,
): ProjectsStatement {
  return {
    sql: `SELECT p."_id"::text AS "projectId"
FROM "Project" p
LEFT JOIN "DataSecuritySetting" s
  ON s."projectId" = p."_id" AND s."deletedAt" IS NULL
WHERE p."deletedAt" IS NULL
  AND p."_id" > $1::uuid
  AND COALESCE(s."isConfigurationScanEnabled", true) = true
  AND EXISTS (
    SELECT 1 FROM "DataStore"
    WHERE "projectId" = p."_id" AND "deletedAt" IS NULL AND "isArchived" = false
  )
ORDER BY p."_id" ASC
LIMIT $2`,
    params: [data.afterProjectId, Math.max(1, Math.floor(data.limit))],
  };
}

/*
 * The projects OneUptime AI's daily owner proposals and record of
 * processing drafts are queued for, after `afterProjectId`, in id order
 * (#12149): OneUptime AI not turned off, and automatic Data Security AI on.
 * Each run reads the project and stops without both
 * (DataStoreOwnerProposalRun, RecordOfProcessingDraftRun).
 */
export function buildAutomaticAiProjectsStatement(
  data: ProjectsPage,
): ProjectsStatement {
  return {
    sql: `SELECT p."_id"::text AS "projectId"
FROM "Project" p
WHERE p."deletedAt" IS NULL
  AND p."_id" > $1::uuid
  AND COALESCE(p."enableAi", true) = true
  AND p."enableAutomaticDataSecurityAi" = true
ORDER BY p."_id" ASC
LIMIT $2`,
    params: [data.afterProjectId, Math.max(1, Math.floor(data.limit))],
  };
}

export default class DataSecurityRunner {
  /*
   * The projects the quarter-hourly discovery is queued for (#12346), every
   * one of them, a page at a time (buildDiscoveryProjectsStatement): never
   * the projects that only sent telemetry, whose stores the telemetry scan
   * makes.
   */
  public static async listDiscoveryProjectIds(): Promise<Array<ObjectID>> {
    return await this.listProjectIdsByPages(buildDiscoveryProjectsStatement);
  }

  /*
   * The other schedules' projects (#12149), each list built from the work
   * its schedule does, every project on it, a page at a time. They shared
   * one list of every project with anything Data Security might watch -
   * every active tenant - which stopped at 20,000 projects, whichever
   * Postgres returned first.
   *
   * The hourly telemetry scan's: the projects that sent telemetry in the
   * hour it reads, and scan it (buildTelemetryScanProjectsStatement).
   */
  public static async listTelemetryScanProjectIds(): Promise<Array<ObjectID>> {
    const seenSince: Date = OneUptimeDate.addRemoveMinutes(
      OneUptimeDate.getCurrentDate(),
      -TELEMETRY_SCAN_SEEN_WITHIN_IN_MINUTES,
    );

    return await this.listProjectIdsByPages(
      (page: ProjectsPage): ProjectsStatement => {
        return buildTelemetryScanProjectsStatement({ ...page, seenSince });
      },
    );
  }

  // The daily evaluation's: the projects with a store to evaluate (buildEvaluationProjectsStatement).
  public static async listEvaluationProjectIds(): Promise<Array<ObjectID>> {
    return await this.listProjectIdsByPages(buildEvaluationProjectsStatement);
  }

  /*
   * OneUptime AI's daily owner proposals' and record of processing drafts':
   * the projects with automatic Data Security AI on, and OneUptime AI not
   * turned off (buildAutomaticAiProjectsStatement).
   */
  public static async listAutomaticAiProjectIds(): Promise<Array<ObjectID>> {
    return await this.listProjectIdsByPages(buildAutomaticAiProjectsStatement);
  }

  // Every project a statement lists, DISCOVERY_PROJECTS_PAGE_SIZE at a time, each page after the last.
  private static async listProjectIdsByPages(
    buildStatement: (page: ProjectsPage) => ProjectsStatement,
  ): Promise<Array<ObjectID>> {
    const projectIds: Array<ObjectID> = [];
    const listed: Set<string> = new Set();
    let afterProjectId: string = FIRST_PROJECT_ID;

    while (true) {
      const statement: ProjectsStatement = buildStatement({
        afterProjectId,
        limit: DISCOVERY_PROJECTS_PAGE_SIZE,
      });
      const rows: unknown =
        await DataStoreService.getRepository().manager.query(
          statement.sql,
          statement.params,
        );
      const page: Array<string> = (Array.isArray(rows) ? rows : [])
        .map((row: { projectId?: unknown }): string => {
          return String(row?.projectId || "");
        })
        .filter((projectId: string): boolean => {
          return ObjectID.isValidUUID(projectId);
        });
      let added: number = 0;

      for (const projectId of page) {
        if (!listed.has(projectId)) {
          listed.add(projectId);
          projectIds.push(new ObjectID(projectId));
          added++;
        }
      }

      const last: string | undefined = page[page.length - 1];

      // A short page is the last; one that lists nothing new never loops.
      if (
        !Array.isArray(rows) ||
        rows.length < DISCOVERY_PROJECTS_PAGE_SIZE ||
        added === 0 ||
        !last ||
        last === afterProjectId
      ) {
        return projectIds;
      }

      afterProjectId = last;
    }
  }

  /*
   * `model` says which scan the setup is for, and so whether the project's
   * names-and-addresses switch for it is on: content scans read free text
   * with the model unless the project turned it off; the hourly telemetry
   * scan only when the project turned it on.
   */
  public static async getScanSetup(
    projectId: ObjectID,
    store?: DataStore | undefined,
    model: "content" | "telemetry" | "none" = "none",
  ): Promise<ScanSetup> {
    const setting: DataSecuritySetting =
      await DataSecuritySettingService.getOrCreateForProject(projectId);
    const rows: Array<DataSecurityCustomDataType> =
      await DataSecurityCustomDataTypeService.findBy({
        query: { projectId, isEnabled: true },
        select: {
          _id: true,
          name: true,
          category: true,
          sensitivity: true,
          pattern: true,
          ignoreCase: true,
          keywords: true,
          requiresKeyword: true,
          nameHints: true,
          validator: true,
        },
        skip: 0,
        limit: 500,
        props: { isRoot: true },
      });
    const customDetectors: Array<ScanDetector> = [];
    const extraHints: Array<{ dataTypeId: string; hints: Array<string> }> = [];
    const customTypes: Map<string, CustomDataTypeSummary> = new Map();

    for (const row of rows) {
      if (!row.id) {
        continue;
      }

      const dataTypeId: string = customDataTypeId(row.id.toString());
      const detector: ScanDetector | null = compileCustomDataType({
        dataTypeId,
        pattern: row.pattern,
        ignoreCase: row.ignoreCase,
        keywords: row.keywords,
        requiresKeyword: row.requiresKeyword,
        nameHints: row.nameHints,
        validator: row.validator as CustomDataTypeValidator | undefined,
      });

      if (detector) {
        customDetectors.push(detector);
      }

      if ((row.nameHints || []).length > 0) {
        extraHints.push({ dataTypeId, hints: row.nameHints || [] });
      }

      if (row.category && row.sensitivity) {
        customTypes.set(dataTypeId, {
          name: row.name || "Custom data type",
          category: row.category,
          sensitivity: row.sensitivity,
        });
      }
    }

    const now: Date = OneUptimeDate.getCurrentDate();

    return {
      setting,
      customTypes,
      options: {
        limits: {
          maxObjects: setting.maxObjectsPerScan || 2000,
          maxBytesPerObject: setting.maxBytesPerObject || 65536,
          maxBytesTotal: setting.maxBytesPerScan || 52428800,
          maxRowsPerTable: setting.maxRowsPerTable || 1000,
          maxTables: setting.maxTablesPerScan || 200,
          deadline: new Date(
            now.getTime() + DATA_SECURITY_TURN_TIME_LIMIT_IN_MS,
          ),
        },
        customDetectors,
        extraHints,
        disabledDataTypeIds: new Set(setting.disabledDataTypeIds || []),
        allowedValues: new Set(
          (setting.allowedValues || []).map((value: string) => {
            return value.trim().toLowerCase();
          }),
        ),
        exclusions: store?.scanExclusions || [],
        previousState:
          (store?.contentScanState as JSONObject | undefined) || undefined,
        fingerprintKey: getFingerprintKey(projectId),
        model: await createModelScanContext({
          /*
           * Telemetry needs both switches: its own sits under the content
           * one on the settings page, and does nothing with that one off.
           */
          isEnabled:
            model === "content"
              ? setting.isModelScanEnabled !== false
              : model === "telemetry"
                ? setting.isModelScanEnabled !== false &&
                  setting.isTelemetryModelScanEnabled === true
                : false,
          scope: model === "telemetry" ? "telemetry" : "content",
          place: "server",
        }),
      },
    };
  }

  /*
   * Connections whose data-security read is due: on for configuration or
   * content, enabled, and either not read for a day, or changed since
   * their last read - by a cloud audit event that touches a store's
   * exposure, in one of the connection's own accounts - when that read is
   * POSTURE_CHANGE_READ_INTERVAL_IN_HOURS old (#12357). Each change counts
   * once the read before it is old enough, so a change seen sooner is read
   * then. A change is the connection's that reads its account
   * (CloudAccount.cloudConnectionId); one in an account no data-security
   * connection reads is every data-security connection's of its project
   * and cloud, as every change of a project was before. When the change
   * log cannot be read, connections are judged by their last read alone.
   * Every connection Data Security is on for is judged, however many
   * (listDataSecurityConnections, #12626).
   *
   * A change is judged by its account's own last read (#12625): the
   * connection's last read of every account, or a later read of only some
   * that read it. An AWS connection whose changes are all in accounts it
   * can name is read for those accounts alone (accountIds): of an
   * organization, a change in one member account reads that account, not
   * all of them. Only a read of every account counts as the day's, so each
   * account is still read in full once a day.
   */
  public static async dueConnections(): Promise<
    Array<DataSecurityConnectionRead>
  > {
    const now: Date = OneUptimeDate.getCurrentDate();
    const connections: Array<CloudConnection> =
      await this.listDataSecurityConnections();

    if (connections.length === 0) {
      return [];
    }

    const since: Date = OneUptimeDate.addRemoveHours(
      now,
      -CONFIGURATION_READ_INTERVAL_IN_HOURS,
    );
    const reads: ConnectionReads = await this.lastReadsSince(since);
    const changedAt: Map<
      string,
      Map<string, Date>
    > = await this.postureChangesByConnection({
      connections,
      since,
    });
    const settledAt: number = OneUptimeDate.addRemoveHours(
      now,
      -POSTURE_CHANGE_READ_INTERVAL_IN_HOURS,
    ).getTime();
    const due: Array<DataSecurityConnectionRead> = [];

    for (const connection of connections) {
      const id: string = connection.id!.toString();
      const fullReadAt: Date | undefined = reads.fullReadAt.get(id);

      if (!fullReadAt) {
        due.push({
          projectId: connection.projectId!,
          cloudConnectionId: connection.id!,
        });
        continue;
      }

      // Of an AWS connection, the accounts its changes name; of any other, none: it is read whole.
      const isAws: boolean =
        String(connection.provider || "").toLowerCase() ===
        CloudProvider.AWS.toLowerCase();
      const changes: Map<string, Date> = changedAt.get(id) || new Map();
      const accountIds: Array<string> = [];
      let isEveryAccountDue: boolean = false;

      for (const [accountId, changed] of changes) {
        const accountReadAt: Date | undefined = reads.accountReadAt.get(
          connectionAccountKeyOf(id, accountId),
        );
        const readAt: Date =
          accountReadAt && accountReadAt.getTime() > fullReadAt.getTime()
            ? accountReadAt
            : fullReadAt;

        if (
          changed.getTime() <= readAt.getTime() ||
          readAt.getTime() > settledAt
        ) {
          continue;
        }

        if (isAws && isAccountId(accountId)) {
          accountIds.push(accountId);
        } else {
          isEveryAccountDue = true;
        }
      }

      if (isEveryAccountDue) {
        due.push({
          projectId: connection.projectId!,
          cloudConnectionId: connection.id!,
        });
      } else if (accountIds.length > 0) {
        due.push({
          projectId: connection.projectId!,
          cloudConnectionId: connection.id!,
          accountIds: accountIds.sort(),
        });
      }
    }

    return due;
  }

  /*
   * Every enabled cloud connection Data Security is on for, its project and
   * cloud, a page of `pageSize` at a time
   * (buildDataSecurityConnectionsStatement, #12626). The due read took the
   * 5,000 newest enabled connections, Data Security on or off, and never
   * judged the rest: their stores were never read.
   */
  public static async listDataSecurityConnections(
    pageSize: number = DATA_SECURITY_CONNECTIONS_PAGE_SIZE,
  ): Promise<Array<CloudConnection>> {
    const limit: number = Math.max(1, Math.floor(pageSize));
    const connections: Array<CloudConnection> = [];
    const listed: Set<string> = new Set();
    let afterConnectionId: string = FIRST_PROJECT_ID;

    while (true) {
      const statement: { sql: string; params: Array<unknown> } =
        buildDataSecurityConnectionsStatement({ afterConnectionId, limit });
      const rows: unknown =
        await CloudConnectionService.getRepository().manager.query(
          statement.sql,
          statement.params,
        );
      const page: Array<{
        cloudConnectionId?: unknown;
        projectId?: unknown;
        provider?: unknown;
      }> = Array.isArray(rows) ? rows : [];
      let last: string = "";

      for (const row of page) {
        const id: string = String(row?.cloudConnectionId || "");
        const projectId: string = String(row?.projectId || "");

        if (!ObjectID.isValidUUID(id)) {
          continue;
        }

        last = id;

        if (listed.has(id) || !ObjectID.isValidUUID(projectId)) {
          continue;
        }

        listed.add(id);

        const connection: CloudConnection = new CloudConnection(
          new ObjectID(id),
        );
        connection.projectId = new ObjectID(projectId);
        connection.provider = String(row.provider || "") as CloudProvider;
        connections.push(connection);
      }

      // A short page is the last; one that moves on to no later id never loops.
      if (page.length < limit || !last || last <= afterConnectionId) {
        return connections;
      }

      afterConnectionId = last;
    }
  }

  /*
   * When each connection's last configuration read since `since` started,
   * in one statement: its last read of every account, and each account's
   * last read of only some (#12625).
   */
  private static async lastReadsSince(since: Date): Promise<ConnectionReads> {
    const rows: Array<{
      cloudConnectionId: string | null;
      accountId?: string | null | undefined;
      lastReadAt: Date | string | null;
    }> = await DataSecurityScanService.getRepository().manager.query(
      LAST_CONFIGURATION_READS_STATEMENT,
      [DataSecurityScanKind.Configuration, since],
    );
    const reads: ConnectionReads = {
      fullReadAt: new Map(),
      accountReadAt: new Map(),
    };

    for (const row of rows) {
      const readAt: Date | null = row.lastReadAt
        ? new Date(row.lastReadAt)
        : null;

      if (!row.cloudConnectionId || !readAt || Number.isNaN(readAt.getTime())) {
        continue;
      }

      const id: string = String(row.cloudConnectionId);
      // No account: a read of every one. An account: a read of only some, which read it.
      const isFullRead: boolean =
        row.accountId === null || row.accountId === undefined;
      const accountId: string = isFullRead ? "" : String(row.accountId).trim();

      if (!isFullRead && !accountId) {
        continue;
      }

      const readsOf: Map<string, Date> = isFullRead
        ? reads.fullReadAt
        : reads.accountReadAt;
      const key: string = isFullRead
        ? id
        : connectionAccountKeyOf(id, accountId);
      const known: Date | undefined = readsOf.get(key);

      if (!known || readAt.getTime() > known.getTime()) {
        readsOf.set(key, readAt);
      }
    }

    return reads;
  }

  /*
   * The newest change since `since` of each account, by the id of the
   * connection whose read it makes due, then by account (trimmed, in small
   * letters; "" when the log names none): each account's newest change goes
   * to the connection that reads the account, or, when no data-security
   * connection does, to every one of its project and cloud. Empty when the
   * change log cannot be read.
   */
  private static async postureChangesByConnection(data: {
    connections: Array<CloudConnection>;
    since: Date;
  }): Promise<Map<string, Map<string, Date>>> {
    const changedAt: Map<string, Map<string, Date>> = new Map();
    const changes: Array<AccountPostureChange> =
      await this.postureChangesByAccount(data.since);

    if (changes.length === 0) {
      return changedAt;
    }

    const readers: Map<string, string> = await this.accountReaders(changes);
    const byId: Map<string, CloudConnection> = new Map();

    for (const connection of data.connections) {
      byId.set(connection.id!.toString(), connection);
    }

    for (const change of changes) {
      const reader: CloudConnection | undefined = byId.get(
        readers.get(accountKeyOf(change)) || "",
      );
      const targets: Array<CloudConnection> = reader
        ? [reader]
        : data.connections.filter((connection: CloudConnection): boolean => {
            return (
              connection.projectId!.toString().toLowerCase() ===
                change.projectId.toLowerCase() &&
              String(connection.provider || "").toLowerCase() ===
                change.provider.toLowerCase()
            );
          });

      const accountId: string = change.accountId.trim().toLowerCase();

      for (const target of targets) {
        const id: string = target.id!.toString();
        const byAccount: Map<string, Date> = changedAt.get(id) || new Map();
        const known: Date | undefined = byAccount.get(accountId);

        if (!known || change.changedAt.getTime() > known.getTime()) {
          byAccount.set(accountId, change.changedAt);
        }

        changedAt.set(id, byAccount);
      }
    }

    return changedAt;
  }

  /*
   * Each account's newest change since `since` that makes its reader's
   * read due (buildPostureChangesStatement); none when the change log
   * cannot be read.
   */
  private static async postureChangesByAccount(
    since: Date,
  ): Promise<Array<AccountPostureChange>> {
    try {
      const result: Results = await ChangeEventService.executeQuery(
        buildPostureChangesStatement(since),
      );
      const response: ResponseJSON<JSONObject> =
        await result.json<JSONObject>();
      const changes: Array<AccountPostureChange> = [];

      for (const row of (response.data || []) as Array<JSONObject>) {
        const projectId: string = String(row["projectId"] || "");
        const changedAt: Date = new Date(Number(row["changedAtInMs"]));

        if (!projectId || Number.isNaN(changedAt.getTime())) {
          continue;
        }

        changes.push({
          projectId,
          provider: String(row["cloudProvider"] || ""),
          accountId: String(row["cloudAccountId"] || ""),
          changedAt,
        });
      }

      return changes;
    } catch (error) {
      logger.error("DataSecurity: could not read cloud changes:");
      logger.error(error);
      return [];
    }
  }

  /*
   * The connection that reads each account the changes name
   * (CloudAccount.cloudConnectionId), by accountKeyOf. An account no
   * connection reads, or one the change log names in other letters, is
   * not in it.
   */
  private static async accountReaders(
    changes: Array<AccountPostureChange>,
  ): Promise<Map<string, string>> {
    const readers: Map<string, string> = new Map();
    const accountIds: Array<string> = Array.from(
      new Set(
        changes
          .map((change: AccountPostureChange): string => {
            return change.accountId.trim();
          })
          .filter(Boolean),
      ),
    );

    if (accountIds.length === 0) {
      return readers;
    }

    const accounts: Array<CloudAccount> = await CloudAccountService.findBy({
      query: {
        projectId: QueryHelper.any(
          Array.from(
            new Set(
              changes.map((change: AccountPostureChange): string => {
                return change.projectId;
              }),
            ),
          ),
        ),
        accountId: QueryHelper.any(accountIds),
      },
      select: {
        projectId: true,
        provider: true,
        accountId: true,
        cloudConnectionId: true,
      },
      skip: 0,
      limit: LIMIT_MAX,
      props: { isRoot: true },
    });

    for (const account of accounts) {
      if (account.projectId && account.accountId && account.cloudConnectionId) {
        readers.set(
          accountKeyOf({
            projectId: account.projectId.toString(),
            provider: account.provider || "",
            accountId: account.accountId,
          }),
          account.cloudConnectionId.toString(),
        );
      }
    }

    return readers;
  }

  /*
   * Reads one connection's stores' configuration and access, and records
   * it. Of an AWS organization connection, only `accountIds` when it names
   * any (#12625): the scan says which (DataSecurityScan.accountScope), and
   * the other accounts' stores keep what their last read found.
   */
  public static async readConnection(
    projectId: ObjectID,
    cloudConnectionId: ObjectID,
    options?: { accountIds?: Array<string> | undefined } | undefined,
  ): Promise<void> {
    const startedAt: Date = OneUptimeDate.getCurrentDate();
    const connection: CloudConnection | null =
      await CloudConnectionService.findOneBy({
        query: { _id: cloudConnectionId, projectId },
        select: {
          _id: true,
          projectId: true,
          provider: true,
          config: true,
          secrets: true,
          isEnabled: true,
        },
        props: { isRoot: true },
      });

    if (
      !connection ||
      !connection.isEnabled ||
      getConnectionDataSecurityLevel(connection.config) === "off"
    ) {
      return;
    }

    // Every request the read sends its cloud, counted for its scan (#12357).
    const requests: CountedTransport = countRequests(
      DataSourceHttpFetch.fetch.bind(DataSourceHttpFetch),
    );
    // The only accounts read, when only some are: a read that fails counts for them alone too.
    let accountScope: Array<string> | undefined = undefined;

    try {
      const settings: CloudConnectionSettings =
        await CloudConnectionService.getConnectorSettings(connection);
      const accounts: Array<string> = await this.connectedAccounts(
        projectId,
        connection.provider,
      );
      let result: CloudDataSecurityReadResult;
      let provider: DataStoreProvider;

      if (connection.provider === CloudProvider.AWS) {
        provider = DataStoreProvider.Aws;
        accountScope = getAwsReadAccountScope(settings, options?.accountIds);
        result = await readAwsDataSecurity(settings, {
          projectId,
          connectionId: cloudConnectionId,
          connectedAccountIds: accounts,
          ...(accountScope ? { accountIds: accountScope } : {}),
          transport: requests.transport,
        });
      } else if (connection.provider === CloudProvider.Azure) {
        provider = DataStoreProvider.Azure;
        result = await readAzureDataSecurity(settings, {
          projectId: projectId.toString(),
          connectionId: cloudConnectionId.toString(),
          connectedSubscriptionIds: accounts,
          transport: requests.transport,
        });
      } else {
        provider = DataStoreProvider.Gcp;
        result = await readGcpDataSecurity(settings, {
          projectId: projectId.toString(),
          connectionId: cloudConnectionId.toString(),
          connectedProjectIds: accounts,
          transport: requests.transport,
        });
      }

      const recorded: number = await DataSecurityDiscovery.recordCloudReads({
        projectId,
        cloudConnectionId,
        provider,
        result,
      });

      const scan: DataSecurityScan = new DataSecurityScan();
      scan.projectId = projectId;
      scan.cloudConnectionId = cloudConnectionId;
      scan.kind = DataSecurityScanKind.Configuration;
      scan.status = result.complete
        ? DataSecurityScanStatus.Succeeded
        : DataSecurityScanStatus.PartlySucceeded;
      scan.startedAt = startedAt;
      scan.finishedAt = OneUptimeDate.getCurrentDate();
      scan.durationInMs = scan.finishedAt.getTime() - startedAt.getTime();
      scan.storesRead = recorded;
      scan.requestsMade = requests.count();

      if (accountScope) {
        scan.accountScope = accountScope;
      }

      scan.findingsFound = 0;
      scan.readLog = result.stores
        .slice(0, 200)
        .map((store: { identity: { name: string } }) => {
          return store.identity.name.slice(0, 300);
        });
      scan.warnings = result.warnings.slice(0, 50).map((warning: string) => {
        return warning.slice(0, 500);
      });

      await DataSecurityScanService.create({
        data: scan,
        props: { isRoot: true },
      });

      await this.proposeOwnersAfterFirstRead({ projectId, cloudConnectionId });
    } catch (error) {
      await DataSecurityFindingWriter.recordFailedScan({
        projectId,
        cloudConnectionId,
        kind: DataSecurityScanKind.Configuration,
        startedAt,
        errorMessage:
          error instanceof Error ? error.message : "The read failed.",
        requestsMade: requests.count(),
        ...(accountScope ? { accountScope } : {}),
      });
    }
  }

  /*
   * A connection read for the first time: OneUptime AI proposes owners for
   * the stores it found (#10374), under the project's switches and AI
   * rules (DataStoreOwnerProposalRun). Only the first read that worked
   * counts. Never fails the read.
   */
  private static async proposeOwnersAfterFirstRead(data: {
    projectId: ObjectID;
    cloudConnectionId: ObjectID;
  }): Promise<void> {
    try {
      const reads: number = (
        await DataSecurityScanService.countBy({
          query: {
            projectId: data.projectId,
            cloudConnectionId: data.cloudConnectionId,
            kind: DataSecurityScanKind.Configuration,
            status: QueryHelper.any([
              DataSecurityScanStatus.Succeeded,
              DataSecurityScanStatus.PartlySucceeded,
            ]),
          },
          props: { isRoot: true },
        })
      ).toNumber();

      if (reads === 1) {
        await queueDataStoreOwnerProposals(data);
      }
    } catch (error) {
      logger.error(
        `DataSecurity: could not have OneUptime AI propose owners after connection ${data.cloudConnectionId.toString()}'s first read:`,
      );
      logger.error(error);
    }
  }

  // The account ids the project has connected for a cloud, for "external".
  public static async connectedAccounts(
    projectId: ObjectID,
    provider: CloudProvider | undefined,
  ): Promise<Array<string>> {
    const rows: Array<{ accountId: string }> =
      await DataStoreService.getRepository().manager.query(
        `SELECT DISTINCT "accountId" FROM "CloudAccount" WHERE "projectId" = $1 AND "provider" = $2 AND "deletedAt" IS NULL LIMIT 5000`,
        [projectId.toString(), provider || ""],
      );

    return rows
      .map((row: { accountId: string }) => {
        return row.accountId;
      })
      .filter((accountId: string) => {
        return Boolean(accountId);
      });
  }

  /*
   * Stores whose content is due, claimed in one statement that holds each
   * an hour on (DataSecurityWorkerClaim): only those a worker may scan -
   * content scanning on for the store and the project, not archived, of a
   * kind a worker samples, of a project that is served - the longest
   * overdue first. Stores scanned from a probe are the probe's to claim.
   */
  public static async claimDueStores(
    limit: number,
  ): Promise<Array<{ projectId: ObjectID; dataStoreId: ObjectID }>> {
    const claimed: Array<{ projectId: ObjectID; dataStoreId: ObjectID }> = [];

    const rows: Array<ClaimedDataStore> = await claimDueDataStoresForWorkers({
      limit,
    });

    for (const row of rows) {
      if (
        !ObjectID.isValidUUID(row._id) ||
        !ObjectID.isValidUUID(row.projectId)
      ) {
        continue;
      }

      claimed.push({
        projectId: new ObjectID(row.projectId),
        dataStoreId: new ObjectID(row._id),
      });
    }

    return claimed;
  }

  /*
   * Samples one store's content. Before it reads anything it asks the
   * claim's rule again (isDataStoreContentScannableByWorkers): a store
   * whose switch was turned off, or whose project turned content scanning
   * off or stopped being served, after it was claimed - or one Scan Now
   * queued - is left alone. It asks once more before it writes what it
   * read, so the same turned off while it read keeps nothing of the scan.
   */
  public static async scanStore(
    projectId: ObjectID,
    dataStoreId: ObjectID,
  ): Promise<void> {
    const startedAt: Date = OneUptimeDate.getCurrentDate();

    if (
      !(await isDataStoreContentScannableByWorkers({ projectId, dataStoreId }))
    ) {
      return;
    }

    // Scanning connects OneUptime's own workers to the store: held back from a trial without a card.
    if (!(await TrialFeatureGate.mayUse(projectId))) {
      return;
    }

    const store: DataStore | null = await DataStoreService.findOneBy({
      query: { _id: dataStoreId, projectId },
      select: {
        _id: true,
        kind: true,
        name: true,
        region: true,
        cloudAccountNumber: true,
        cloudConnectionId: true,
        providerResourceId: true,
        connectionString: true,
        scanExclusions: true,
        contentScanState: true,
        isContentScanEnabled: true,
        scanProbeId: true,
      },
      props: { isRoot: true },
    });

    if (!store?.id || !store.isContentScanEnabled || store.scanProbeId) {
      return;
    }

    const setup: ScanSetup = await this.getScanSetup(
      projectId,
      store,
      "content",
    );

    if (setup.setting.isContentScanEnabled === false) {
      return;
    }

    // The data types OneUptime AI drafted from its fields, counted in shadow (#10371).
    setup.options.shadowDetectors =
      await DataTypeProving.getShadowDetectorsForStore({
        projectId,
        dataStoreId,
      });

    try {
      const result: ContentScanResult | null = await this.sampleStore(
        projectId,
        store,
        setup.options,
      );

      /*
       * And again before anything of the scan is written. A scan reads for
       * minutes (8 for a bucket), and a store whose switch, or whose
       * project's, was turned off in that time, or whose project was
       * suspended, keeps no finding and no masked sample of it - as a
       * probe's result is not kept then either (OneUptime issue #8391), and
       * as the telemetry scan asks again before it writes.
       */
      if (
        !(await isDataStoreContentScannableByWorkers({
          projectId,
          dataStoreId,
        }))
      ) {
        return;
      }

      // What the names-and-addresses model read, and whether its time ran out.
      if (result) {
        for (const warning of getModelWarnings(
          setup.options.model,
          CONTENT_STORE_KEY,
        )) {
          if (!result.warnings.includes(warning)) {
            result.warnings.push(warning);
          }
        }
      }

      if (!result) {
        await DataSecurityFindingWriter.recordFailedScan({
          projectId,
          dataStoreId,
          kind: DataSecurityScanKind.Content,
          startedAt,
          status: DataSecurityScanStatus.Skipped,
          errorMessage:
            "Content scanning needs the connection's content permission, or a connection string for a store you run.",
        });
        return;
      }

      await DataSecurityFindingWriter.recordContentScan({
        projectId,
        dataStoreId,
        kind: DataSecurityScanKind.Content,
        result,
        startedAt,
        keepMaskedSamples: setup.setting.keepMaskedSamples !== false,
        contentScanIntervalInHours:
          setup.setting.contentScanIntervalInHours || 24,
        customDataTypes: setup.customTypes,
      });
    } catch (error) {
      await DataSecurityFindingWriter.recordFailedScan({
        projectId,
        dataStoreId,
        kind: DataSecurityScanKind.Content,
        startedAt,
        errorMessage:
          error instanceof Error ? error.message : "The scan failed.",
      });
    }
  }

  // The scanner each kind of store is read with, or null when none may run.
  private static async sampleStore(
    projectId: ObjectID,
    store: DataStore,
    options: ContentScanOptions,
  ): Promise<ContentScanResult | null> {
    const info: DataStoreKindInfo | undefined = getDataStoreKindInfo(
      store.kind,
    );

    if (!info?.contentScannable) {
      return null;
    }

    if (info.provider === DataStoreProvider.SelfManaged) {
      if (!store.connectionString) {
        return null;
      }

      /*
       * A search cluster, over its HTTP API (#11140): every request
       * guarded as a data source's is, and its exposure checked from
       * where the workers run.
       */
      if (isSearchEngineDataStoreKind(store.kind)) {
        return await sampleSearchStore(
          { kind: store.kind!, connectionString: store.connectionString },
          options,
          {
            transport: createSearchTransport(),
            readFrom: getWorkersPostureReadFrom(IsBillingEnabled),
          },
        );
      }

      const connection: DatabaseConnection = {
        engine:
          store.kind === DataStoreKind.MySql
            ? "mysql"
            : store.kind === DataStoreKind.SqlServer
              ? "sqlserver"
              : "postgresql",
        connectionString: store.connectionString,
      };

      await assertDatabaseConnectionAllowed(connection);

      return sampleDatabase(connection, options);
    }

    if (!store.cloudConnectionId) {
      return null;
    }

    const connection: CloudConnection | null =
      await CloudConnectionService.findOneBy({
        query: { _id: store.cloudConnectionId, projectId },
        select: {
          _id: true,
          projectId: true,
          provider: true,
          config: true,
          secrets: true,
        },
        props: { isRoot: true },
      });

    if (
      !connection ||
      getConnectionDataSecurityLevel(connection.config) !== "content"
    ) {
      return null;
    }

    const settings: CloudConnectionSettings =
      await CloudConnectionService.getConnectorSettings(connection);
    const name: string = store.name || "";

    if (store.kind === DataStoreKind.AwsS3Bucket) {
      const reader: ObjectStoreReader = createAwsObjectStoreReader(settings, {
        connectionId: connection.id!,
        bucket: name,
        region: store.region || "us-east-1",
        accountNumber: store.cloudAccountNumber || "",
      });

      return sampleObjectStore(reader, options);
    }

    if (store.kind === DataStoreKind.GcpStorageBucket) {
      return sampleObjectStore(
        createGcsObjectStoreReader(settings, {
          connectionId: connection.id!.toString(),
          bucket: name,
        }),
        options,
      );
    }

    if (store.kind === DataStoreKind.AzureStorageAccount) {
      const containers: Array<string> = await listAzureBlobContainers(
        settings,
        {
          connectionId: connection.id!.toString(),
          accountName: name,
        },
      );

      return this.sampleStorageAccount({
        containers,
        options,
        readerOf: (containerName: string): ObjectStoreReader => {
          return createAzureBlobObjectStoreReader(settings, {
            connectionId: connection.id!.toString(),
            accountName: name,
            containerName,
          });
        },
      });
    }

    if (store.kind === DataStoreKind.GcpBigQueryDataset) {
      return this.sampleBigQuery(
        settings,
        connection.id!.toString(),
        store,
        options,
      );
    }

    return null;
  }

  /*
   * A storage account's containers, each sampled as a bucket is, as one
   * store's result. Each container keeps its own state - what it read and
   * when, what the model had no time for - which used to be lost, so every
   * scan of an account read the same newest objects again. With the model
   * on, the containers take turns at its time as tables do (#10928): the
   * first is the one it stopped in.
   */
  public static async sampleStorageAccount(data: {
    containers: ReadonlyArray<string>;
    options: ContentScanOptions;
    readerOf: (containerName: string) => ObjectStoreReader;
    sample?: typeof sampleObjectStore | undefined;
  }): Promise<ContentScanResult> {
    const merged: ContentScanResult = emptyContentScanResult();
    const previous: JSONObject | undefined = data.options.previousState;
    const previousContainers: JSONObject = readContainerStates(previous);
    const resumeAt: string | null = readModelResumeAt(previous);
    const turn: ModelTurnTracker = new ModelTurnTracker({
      model: data.options.model,
      previous: resumeAt,
    });
    const sampled: Array<string> = data.containers.slice(
      0,
      MAX_CONTAINERS_PER_ACCOUNT,
    );
    const ordered: Array<string> = turn.isTurning
      ? rotateForModel(
          sampled,
          (containerName: string): string => {
            return containerName;
          },
          resumeAt,
        )
      : sampled;
    // Every container's state together no larger than one bucket's.
    const entriesPerContainer: number = Math.max(
      1,
      Math.floor(MAX_STATE_ENTRIES / Math.max(1, ordered.length)),
    );
    const nextContainers: JSONObject = {};

    for (const [index, containerName] of ordered.entries()) {
      const containerState: unknown = previousContainers[containerName];

      turn.begin();

      const part: ContentScanResult = await (data.sample || sampleObjectStore)(
        data.readerOf(containerName),
        {
          ...data.options,
          previousState:
            containerState &&
            typeof containerState === "object" &&
            !Array.isArray(containerState)
              ? (containerState as JSONObject)
              : undefined,
        },
      );

      turn.end(containerName, ordered[(index + 1) % ordered.length] || null);
      this.mergeInto(merged, part, `${containerName}/`);

      const capped: JSONObject | undefined = capObjectStoreState(
        part.nextState,
        entriesPerContainer,
      );

      if (capped) {
        nextContainers[containerName] = capped;
      }
    }

    merged.isComplete =
      merged.isComplete && data.containers.length <= MAX_CONTAINERS_PER_ACCOUNT;

    // An account with no container keeps nothing: there is nothing to skip next time.
    if (ordered.length === 0) {
      return merged;
    }

    merged.nextState = { [CONTAINER_STATES_KEY]: nextContainers };

    if (turn.isTurning) {
      merged.nextState = withModelResumeAt(merged.nextState, turn.nextResumeAt);
    }

    return merged;
  }

  private static mergeInto(
    target: ContentScanResult,
    part: ContentScanResult,
    prefix: string,
  ): void {
    for (const location of part.locations) {
      target.locations.push({
        ...location,
        location: prefix + location.location,
      });
    }

    const unplacedFields: Array<UnplacedField> = target.unplacedFields || [];

    for (const unplaced of part.unplacedFields || []) {
      if (unplacedFields.length >= MAX_UNPLACED_FIELDS_PER_SCAN) {
        break;
      }

      const location: string = prefix + unplaced.location;

      if (location.length <= MAX_UNPLACED_LOCATION_LENGTH) {
        unplacedFields.push({ ...unplaced, location });
      }
    }

    target.unplacedFields = unplacedFields;

    if (part.shadowCounts) {
      target.shadowCounts = target.shadowCounts || {};
      mergeShadowCounts(target.shadowCounts, part.shadowCounts, prefix);
    }

    target.readLog.push(
      ...part.readLog.map((entry: string) => {
        return prefix + entry;
      }),
    );
    target.objectsRead += part.objectsRead;
    target.rowsRead += part.rowsRead;
    target.bytesRead += part.bytesRead;
    target.warnings.push(...part.warnings);
    target.plaintextPasswordFields.push(...part.plaintextPasswordFields);
    target.isComplete = target.isComplete && part.isComplete;

    for (const [dataTypeId, sketch] of Object.entries(part.fingerprints)) {
      if (!target.fingerprints[dataTypeId]) {
        target.fingerprints[dataTypeId] = sketch;
      }
    }

    if (typeof part.estimatedRecords === "number") {
      target.estimatedRecords =
        (target.estimatedRecords || 0) + part.estimatedRecords;
    }
  }

  private static async sampleBigQuery(
    settings: CloudConnectionSettings,
    connectionId: string,
    store: DataStore,
    options: ContentScanOptions,
  ): Promise<ContentScanResult> {
    const [projectPart, datasetPart] = (store.providerResourceId || "")
      .replace(/^.*\/projects\//, "")
      .split("/datasets/");
    const sample: {
      tables: Array<{
        table: string;
        columns: Array<string>;
        rows: Array<Record<string, unknown>>;
      }>;
      warnings: Array<string>;
    } = await readBigQuerySample(settings, {
      connectionId,
      projectId: projectPart || store.cloudAccountNumber || "",
      datasetId: datasetPart || store.name || "",
      maxTables: options.limits.maxTables,
      maxRowsPerTable: options.limits.maxRowsPerTable,
    });
    const result: ContentScanResult = emptyContentScanResult();
    const highConfidence: Map<string, Array<string>> = new Map();
    const unplacedFields: Array<UnplacedField> = [];
    const shadowCounts: ShadowCounts = {};
    /*
     * With the model on, the dataset's tables take turns at its time
     * (#10928): read from the one it stopped at last scan.
     */
    const resumeAt: string | null = readModelResumeAt(options.previousState);
    const turn: ModelTurnTracker = new ModelTurnTracker({
      model: options.model,
      previous: resumeAt,
    });
    const tables: typeof sample.tables = turn.isTurning
      ? rotateForModel(
          sample.tables,
          (table: { table: string }): string => {
            return table.table;
          },
          resumeAt,
        )
      : sample.tables;

    for (const [index, table] of tables.entries()) {
      const collector: FieldCollector = new FieldCollector();

      for (const row of table.rows) {
        collector.addRecord(row);
      }

      result.readLog.push(table.table);
      result.rowsRead += table.rows.length;

      const locations: Array<LocationFindings> = [];

      // The names-and-addresses model reads the table's free-text columns.
      turn.begin();

      const recognitions: ModelRecognitions | undefined = await recognizeFields(
        options.model,
        CONTENT_STORE_KEY,
        collector.getFields(),
      );

      turn.end(table.table, tables[(index + 1) % tables.length]?.table || null);

      for (const field of collector.getFields()) {
        // The drafts run in shadow, each alone: counted, never found (#10371).
        countShadowField({
          counts: shadowCounts,
          detectors: options.shadowDetectors || [],
          location: `${table.table}.${field.path}`,
          values: field.values,
          allowedValues: options.allowedValues,
        });

        const classifications: Array<FieldClassification> = classifyField(
          field.path,
          field.values,
          {
            // Every built-in detector, and the project's own types beside them.
            detectors:
              options.customDetectors.length > 0
                ? [...BUILT_IN_DETECTORS, ...options.customDetectors]
                : undefined,
            disabledDataTypeIds: options.disabledDataTypeIds,
            allowedValues: options.allowedValues,
            extraHints: options.extraHints,
            recognitions,
          },
        );

        if (classifications.length > 0) {
          locations.push({
            location: `${table.table}.${field.path}`,
            locationKind: DataStoreLocationKind.Column,
            classifications,
          });
        } else if (unplacedFields.length < MAX_UNPLACED_FIELDS_PER_SCAN) {
          // Not placed, nor known to be safe: described for OneUptime AI, never its values.
          const unplaced: UnplacedField | null = describeUnplacedField({
            path: `${table.table}.${field.path}`,
            values: field.values,
            neighbours: table.columns.map((column: string): string => {
              return `${table.table}.${column}`;
            }),
            locationKind: DataStoreLocationKind.Column,
          });

          if (unplaced) {
            unplacedFields.push(unplaced);
          }
        }

        this.collectForFingerprint(field, classifications, highConfidence);
      }

      result.locations.push(...locations);
    }

    result.unplacedFields = unplacedFields;

    if ((options.shadowDetectors || []).length > 0) {
      result.shadowCounts = shadowCounts;
    }

    for (const [dataTypeId, values] of highConfidence) {
      result.fingerprints[dataTypeId] = buildFingerprint(
        values,
        options.fingerprintKey,
      );
    }

    result.warnings.push(...sample.warnings);
    result.isComplete = sample.tables.length < options.limits.maxTables;

    if (turn.isTurning) {
      result.nextState = withModelResumeAt(result.nextState, turn.nextResumeAt);
    }

    return result;
  }

  private static collectForFingerprint(
    field: CollectedField,
    classifications: Array<FieldClassification>,
    into: Map<string, Array<string>>,
  ): void {
    for (const classification of classifications) {
      if (classification.confidence !== "High" || classification.isFreeText) {
        continue;
      }

      const values: Array<string> = into.get(classification.dataTypeId) || [];

      for (const value of field.values) {
        if (typeof value === "string" && values.length < 2000) {
          values.push(value.trim().toLowerCase());
        }
      }

      into.set(classification.dataTypeId, values);
    }
  }

  /*
   * Scans a project's telemetry: each service's logs, traces, exceptions,
   * replays, AI conversations and metrics become stores of their own, and
   * a finding a scrub rule or a metric pipeline rule already masks is
   * marked so.
   *
   * Nothing is read of a project that is not served or that turned
   * telemetry scanning off, nor of a service whose store turned content
   * scanning off (DataSecurityTelemetryScanRule). Both are asked again
   * before anything is written, so a switch turned off while the scan ran
   * keeps what it read out of the findings.
   */
  public static async scanTelemetry(projectId: ObjectID): Promise<void> {
    const startedAt: Date = OneUptimeDate.getCurrentDate();

    if (!(await isProjectTelemetryScannable(projectId))) {
      return;
    }

    const setup: ScanSetup = await this.getScanSetup(
      projectId,
      undefined,
      "telemetry",
    );

    if (setup.setting.isTelemetryScanEnabled === false) {
      return;
    }

    const ownersNotScanned: TelemetryOwnersNotScanned | null =
      await this.readTelemetryOwnersNotScanned(projectId);

    // Which services must be left out is unknown: nothing is read.
    if (!ownersNotScanned) {
      return;
    }

    const results: Array<{
      serviceId: string;
      serviceName?: string | undefined;
      kind: DataStoreKind;
      result: ContentScanResult;
    }> = await scanProjectTelemetry({
      projectId,
      sampleSize: setup.setting.telemetrySampleSize || 500,
      since: OneUptimeDate.addRemoveHours(startedAt, -1),
      options: setup.options,
      ownersNotScanned,
      // Each service's metrics go on in turn from where the last scan stopped.
      metricCursors: await this.readMetricCursors(projectId),
      // The data types OneUptime AI drafted, counted in shadow on their stores (#10371).
      shadowDetectorsByStore:
        await DataTypeProving.getTelemetryShadowDetectors(projectId),
    });

    if (results.length === 0) {
      return;
    }

    // The switches again, as they are now: one turned off while it read wins.
    const ownersNotScannedNow: TelemetryOwnersNotScanned | null =
      (await isProjectTelemetryScannable(projectId))
        ? await this.readTelemetryOwnersNotScanned(projectId)
        : null;

    if (!ownersNotScannedNow) {
      return;
    }
    /*
     * Which findings ingest already masks. When the scrub rules cannot be
     * read, findings keep the mark they had rather than all turning
     * "not scrubbed" at once.
     */
    let coverage: ScrubCoverage | null = null;

    try {
      coverage = await getScrubCoverage(projectId);
    } catch (error) {
      logger.error(
        `DataSecurity: could not read the scrub rules of project ${projectId.toString()}:`,
      );
      logger.error(error);
    }

    for (const item of results) {
      if (
        !ObjectID.isValidUUID(item.serviceId) ||
        isTelemetryOwnerNotScanned(
          ownersNotScannedNow,
          item.kind,
          item.serviceId,
        )
      ) {
        continue;
      }

      const dataStoreId: ObjectID | null =
        await DataSecurityDiscovery.ensureTelemetryStore({
          projectId,
          serviceId: new ObjectID(item.serviceId),
          serviceName: item.serviceName || "Service",
          kind: item.kind,
        });

      if (!dataStoreId) {
        continue;
      }

      await DataSecurityFindingWriter.recordContentScan({
        projectId,
        dataStoreId,
        kind: DataSecurityScanKind.Telemetry,
        result: item.result,
        startedAt,
        keepMaskedSamples: setup.setting.keepMaskedSamples !== false,
        contentScanIntervalInHours: 1,
        customDataTypes: setup.customTypes,
      });

      if (coverage) {
        await this.markScrubbed(
          dataStoreId,
          item.kind,
          coverage,
          item.serviceId,
        );
      }
    }
  }

  /*
   * Where each service's metrics' rotation stopped, from its metrics store
   * (issue #9755): the scan reads the next ones in turn from there. When
   * the stores cannot be read, each rotation starts again from the start
   * of its ring - its metrics are still read, in the same order.
   */
  public static async readMetricCursors(
    projectId: ObjectID,
  ): Promise<Map<string, number>> {
    const cursors: Map<string, number> = new Map();

    try {
      const stores: Array<DataStore> = await DataStoreService.findBy({
        query: { projectId, kind: DataStoreKind.TelemetryMetrics },
        select: { _id: true, serviceId: true, contentScanState: true },
        skip: 0,
        limit: LIMIT_MAX,
        props: { isRoot: true },
      });

      for (const store of stores) {
        const serviceId: string = store.serviceId?.toString() || "";
        const cursor: number | undefined = readMetricRotationCursor(
          store.contentScanState,
        );

        if (serviceId && cursor !== undefined) {
          cursors.set(serviceId.toLowerCase(), cursor);
        }
      }
    } catch (error) {
      logger.warn(
        `DataSecurity: could not read where project ${projectId.toString()}'s metrics were read up to; each service's turn starts again:`,
      );
      logger.warn(error);
    }

    return cursors;
  }

  /*
   * The services whose telemetry store of a kind turned content scanning
   * off, or null when they cannot be read: then the scan reads nothing,
   * rather than read one a person turned off.
   */
  private static async readTelemetryOwnersNotScanned(
    projectId: ObjectID,
  ): Promise<TelemetryOwnersNotScanned | null> {
    try {
      return await getTelemetryOwnersNotScanned(projectId);
    } catch (error) {
      logger.error(
        `DataSecurity: could not read which telemetry stores of project ${projectId.toString()} turned content scanning off; its telemetry is not scanned this time:`,
      );
      logger.error(error);
      return null;
    }
  }

  /*
   * Which of a telemetry store's findings a rule already hides at ingest:
   * the store's service is named, as a metric pipeline rule may be its own.
   */
  private static async markScrubbed(
    dataStoreId: ObjectID,
    kind: DataStoreKind,
    coverage: ScrubCoverage,
    serviceId: string,
  ): Promise<void> {
    const findings: Array<{
      id?: ObjectID | null;
      dataTypeId?: string;
      location?: string;
      isScrubbed?: boolean;
      isFoundByContext?: boolean | null;
      isFoundByModel?: boolean;
    }> = await DataStoreFindingService.findBy({
      query: { dataStoreId },
      select: {
        _id: true,
        dataTypeId: true,
        location: true,
        isScrubbed: true,
        // How its values were found says whether a rule hides them (#11502).
        isFoundByContext: true,
        isFoundByModel: true,
      },
      skip: 0,
      limit: 2000,
      props: { isRoot: true },
    });

    for (const finding of findings) {
      if (!finding.id || !finding.dataTypeId || !finding.location) {
        continue;
      }

      const scrubbed: boolean = isFindingScrubbed(coverage, {
        kind,
        dataTypeId: finding.dataTypeId,
        location: finding.location,
        serviceId,
        ...readFoundByOf(finding),
      });

      if (scrubbed !== Boolean(finding.isScrubbed)) {
        await DataStoreFindingService.updateColumnsByIdWithoutHooks({
          id: finding.id,
          data: { isScrubbed: scrubbed },
        });
      }
    }
  }
}
