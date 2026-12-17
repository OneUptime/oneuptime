import TrialFeatureGate, {
  TrialHeldBackFeature,
} from "../Utils/Billing/TrialFeatureGate";
import { normalizeWatchedPaths } from "../../Types/DataObservability/StoragePaths";
import { normalizeWatchedDataverseTables } from "../../Types/DataObservability/DataverseWatchedTables";
import ProjectReferencesService from "./ProjectReferencesService";
import Model from "../../Models/DatabaseModels/DataStore";
import DataStoreFeedService from "./DataStoreFeedService";
import { DataStoreFeedEventType } from "../../Models/DatabaseModels/DataStoreFeed";
import DataStoreLabelRuleEngineService from "./DataStoreLabelRuleEngineService";
import DataStoreOwnerRuleEngineService from "./DataStoreOwnerRuleEngineService";
import DataSecurityIssueService from "./DataSecurityIssueService";
import UserService from "./UserService";
import DatabaseConfig from "../DatabaseConfig";
import CreateBy from "../Types/Database/CreateBy";
import DeleteBy from "../Types/Database/DeleteBy";
import UpdateBy from "../Types/Database/UpdateBy";
import { OnCreate, OnDelete, OnUpdate } from "../Types/Database/Hooks";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import logger, { LogAttributes } from "../Utils/Logger";
import { queueDataSecurityEvaluation } from "../Utils/DataSecurity/DataSecurityJobs";
import { describeDataStoreChanges } from "../Utils/DataSecurity/DataStoreChangeFeed";
import DataSecurityIssueAlerts, {
  ClosedDataSecurityIssue,
} from "../Utils/DataSecurity/DataSecurityIssueAlerts";
import DataSecurityIssue from "../../Models/DatabaseModels/DataSecurityIssue";
import URL from "../../Types/API/URL";
import Includes from "../../Types/BaseDatabase/Includes";
import LIMIT_MAX from "../../Types/Database/LimitMax";
import DataSecurityIssueStatus from "../../Types/DataSecurity/DataSecurityIssueStatus";
import { Blue500, Gray500, Yellow500 } from "../../Types/BrandColors";
import OneUptimeDate from "../../Types/Date";
import BadDataException from "../../Types/Exception/BadDataException";
import { JSONObject, JSONValue } from "../../Types/JSON";
import {
  RecordField,
  RecordFieldValue,
  readWrittenRecordValue,
} from "../../Types/DataSecurity/RecordOfProcessing";
import ObjectID from "../../Types/ObjectID";
import { isDataSensitivity } from "../../Types/DataSecurity/DataSensitivity";
import DataStoreEnvironment, {
  ALL_DATA_STORE_ENVIRONMENTS,
} from "../../Types/DataSecurity/DataStoreEnvironment";
import {
  DataStoreKind,
  DataStoreKindInfo,
  DataStoreProvider,
  getDataStoreKindInfo,
  isSearchEngineDataStoreKind,
} from "../../Types/DataSecurity/DataStoreKind";
import {
  DataStoreExposure,
  DataStorePostureFacts,
  getDataStoreExposure,
} from "../../Types/DataSecurity/DataStorePosture";
import { DATA_OBSERVABILITY_KINDS } from "../Utils/DataObservability/DataObservabilityEngines";
import ProjectCatalogs from "../Utils/DataObservability/ProjectCatalogCache";
import {
  readSearchConnection,
  SEARCH_CONNECTION_EXAMPLE,
  SearchConnectionError,
} from "../Utils/DataSecurity/Content/SearchStoreConnection";
import { mdText, MarkdownText } from "../../Utils/Markdown/FeedMarkdown";
import RelationIdUtil from "../Utils/Database/RelationIdUtil";
import {
  getMakeDueNowParameters,
  getMakeDueNowStatement,
  readMadeDueProbeIds,
} from "../Utils/Probe/ClaimSetAside";
import ProbePendingWorkHints from "../Utils/Probe/ProbePendingWorkHints";
import { ProbePendingWorkFeature } from "../../Types/Probe/ProbePendingWork";

/*
 * Data stores: most are discovered and written by OneUptime alone
 * (DataSecurityDiscovery), with root props. People add the ones no scan can
 * find - a database only a probe can reach - and change how a store is
 * treated: its environment, a sensitivity of their own, whether it is
 * public by design or used for AI, how it may be scanned. Any of those
 * changes what the checks say, so a change queues the project's
 * evaluation; a new store gets the project's owner and label rules.
 *
 * The store's Timeline (DataStoreFeed) says when it was found or added,
 * what a person changed on it and to what (DataStoreChangeFeed), and when
 * discovery stopped seeing it or found it again.
 *
 * A store deleted takes its issues with it; an alert an open one raised
 * ends with it (DataSecurityIssueAlerts), as when its check passes.
 */

// Why a deleted store's issues are no longer open, for their alerts.
export const DELETED_STORE_WHY: string = "its store was deleted";

interface DeletedStores {
  stores: Array<Model>;
  // Their open issues, read before the delete takes them.
  openIssues: Array<DataSecurityIssue>;
}

/*
 * The databases Data Security samples with a driver, by the scheme of
 * their connection strings: each kind's own, so a MySQL string saved on a
 * PostgreSQL store is refused now rather than failing every scan later.
 */
const DATABASE_CONNECTION_SCHEMES: Readonly<
  Partial<Record<string, { scheme: RegExp; refusal: string }>>
> = {
  [DataStoreKind.PostgreSql]: {
    scheme: /^(postgres|postgresql):\/\//i,
    refusal:
      "Enter a PostgreSQL connection string, such as postgresql://reader:password@db.internal:5432/app.",
  },
  [DataStoreKind.MySql]: {
    scheme: /^(mysql|mariadb):\/\//i,
    refusal:
      "Enter a MySQL or MariaDB connection string, such as mysql://reader:password@db.internal:3306/app.",
  },
  [DataStoreKind.SqlServer]: {
    scheme: /^(mssql|sqlserver):\/\//i,
    refusal:
      "Enter a SQL Server connection string, such as mssql://reader:password@db.internal:1433/app.",
  },
};

// The two names a store's scan probe is written by (RelationIdUtil).
const SCAN_PROBE_KEYS: Array<string> = ["scanProbeId", "scanProbe"];

// When a probe next collects a store's tables, and next scans its content.
export const PROBE_STORE_DUE_COLUMNS: ReadonlyArray<string> = [
  "nextTableHealthCollectionAt",
  "nextContentScanAt",
];

// The probe work each of those comes due for (#12511).
export const PROBE_STORE_DUE_COLUMN_FEATURES: Readonly<
  Record<string, ProbePendingWorkFeature>
> = {
  nextTableHealthCollectionAt: ProbePendingWorkFeature.DataObservability,
  nextContentScanAt: ProbePendingWorkFeature.DataSecurity,
};

// The most rows one of the bulk statements (markSeen, markConfigurationRead) writes.
export const STORE_BULK_WRITE_BATCH_SIZE: number = 1000;

// One statement's share of the ids, from `start`, as text for its uuid[].
function idsOf(ids: Array<ObjectID>, start: number): Array<string> {
  return ids
    .slice(start, start + STORE_BULK_WRITE_BATCH_SIZE)
    .map((id: ObjectID): string => {
      return id.toString();
    });
}

// What a person may set about a store that changes what its checks say.
const PEOPLE_SET_COLUMNS_THAT_DECIDE_CHECKS: ReadonlyArray<string> = [
  "environment",
  "sensitivityOverride",
  "isPublicByDesign",
  "isAiData",
  "isContentScanEnabled",
  "scanExclusions",
];

export class Service extends ProjectReferencesService<Model> {
  public constructor() {
    super(Model);
  }

  public static readEnvironment(value: unknown): string {
    if (
      typeof value !== "string" ||
      !(ALL_DATA_STORE_ENVIRONMENTS as ReadonlyArray<string>).includes(value)
    ) {
      throw new BadDataException(
        "Choose the store's environment: Production, Staging, Development, Test or Unknown.",
      );
    }

    return value;
  }

  /*
   * The legal basis and the people a person writes into the store's record
   * (#10375), as the record reads them: one of the six bases, the listed
   * categories of people each once - or nothing, to empty the field.
   */
  public static readRecordColumns(data: JSONObject): void {
    const columns: Array<[string, RecordField]> = [
      ["legalBasis", RecordField.LegalBasis],
      ["dataSubjects", RecordField.People],
    ];

    for (const [column, field] of columns) {
      if (data[column] === undefined) {
        continue;
      }

      const read:
        | { isRead: true; value: RecordFieldValue | null }
        | { isRead: false; refusal: string } = readWrittenRecordValue(
        field,
        data[column],
      );

      if (!read.isRead) {
        throw new BadDataException(read.refusal);
      }

      data[column] = read.value as JSONValue;
    }
  }

  public static readSensitivityOverride(value: unknown): string | null {
    if (value === null || value === undefined || value === "") {
      return null;
    }

    if (!isDataSensitivity(value)) {
      throw new BadDataException(
        "Choose a sensitivity: Restricted, Confidential, Internal or Public.",
      );
    }

    return value;
  }

  /*
   * A store a person adds is scanned with a read-only connection string
   * its kind's sampler reads: a database's by its engine's scheme, a search
   * cluster's by its address (SearchStoreConnection, #11140). Anything else
   * is refused now rather than failing every scan later, and so is a
   * connection string for a kind nothing in OneUptime reads one for: it
   * would be saved and never used. The warehouses and databases only Data
   * Observability reads take theirs as its engine reads them, checked when
   * it connects.
   *
   * OneUptime's own writes - Data Observability connecting a store it
   * found - are trimmed and kept: its engines say what they read.
   */
  public static readConnectionString(
    value: unknown,
    kind?: string | null | undefined,
    props?: { isRoot?: boolean | undefined } | undefined,
  ): string | null {
    if (value === null || value === undefined || value === "") {
      return null;
    }

    if (typeof value !== "string") {
      throw new BadDataException("The connection string must be text.");
    }

    const trimmed: string = value.trim();

    if (!trimmed) {
      return null;
    }

    if (props?.isRoot) {
      return trimmed;
    }

    const database: { scheme: RegExp; refusal: string } | undefined = kind
      ? DATABASE_CONNECTION_SCHEMES[kind]
      : undefined;

    if (database) {
      if (!database.scheme.test(trimmed)) {
        throw new BadDataException(database.refusal);
      }

      return trimmed;
    }

    if (isSearchEngineDataStoreKind(kind)) {
      try {
        readSearchConnection(trimmed);
      } catch (error) {
        throw new BadDataException(
          error instanceof SearchConnectionError
            ? error.message
            : `Enter the cluster's address with a read-only user, such as ${SEARCH_CONNECTION_EXAMPLE}.`,
        );
      }

      return trimmed;
    }

    if (kind && DATA_OBSERVABILITY_KINDS.includes(kind as DataStoreKind)) {
      return trimmed;
    }

    const info: DataStoreKindInfo | undefined = getDataStoreKindInfo(kind);

    throw new BadDataException(
      `OneUptime cannot sample ${
        info ? `a ${info.kind} store's` : "this kind of store's"
      } content yet, so it takes no connection string. Leave it empty: the store is still tracked.`,
    );
  }

  @CaptureSpan()
  protected override async onBeforeCreate(
    createBy: CreateBy<Model>,
  ): Promise<OnCreate<Model>> {
    await super.onBeforeCreate(createBy);

    /*
     * A store outside OneUptime - a database, a cloud account, an object
     * store - is held back from a trial without a card
     * (Utils/Billing/TrialFeatureGate). OneUptime's own record of the
     * project's telemetry is not.
     */
    if (Service.isOutsideOneUptime(createBy.data.kind)) {
      await TrialFeatureGate.assertMayUse({
        projectId: createBy.props.tenantId || createBy.data.projectId,
        feature: TrialHeldBackFeature.DataStores,
        props: createBy.props,
      });
    }

    /*
     * What a new store's exposure is before anything reads it (#11140):
     * Not checked yet, or Can't be checked for a kind nothing reads -
     * never the Unknown of a read that could not tell. A store found with
     * its configuration is worked out from it; one declared keeps its own.
     */
    if (
      !createBy.data.exposure ||
      createBy.data.exposure === DataStoreExposure.Unknown
    ) {
      createBy.data.exposure = getDataStoreExposure(
        createBy.data.posture as DataStorePostureFacts | undefined,
        createBy.data.kind,
      );
    }

    // A Dataverse environment's tables named to watch (#12552): logical names, each once, or none.
    if (createBy.data.watchedTables !== undefined) {
      createBy.data.setColumnValue(
        "watchedTables",
        normalizeWatchedDataverseTables(createBy.data.watchedTables),
      );
    }

    if (createBy.props.isRoot) {
      return { createBy: createBy, carryForward: undefined };
    }

    // A store a person adds: what they may say, and what follows from it.
    const info: DataStoreKindInfo | undefined = getDataStoreKindInfo(
      createBy.data.kind,
    );

    if (!info) {
      throw new BadDataException("Choose what kind of store it is.");
    }

    /*
     * Security Events, Network Flows and the address vault are OneUptime's
     * own, declared for every project that has one (DeclaredDataStores,
     * #10398): one added by hand would be a second, with nothing in it.
     */
    if (info.isDeclared) {
      throw new BadDataException(
        `OneUptime adds the ${info.kind} store itself, once your project has such data.`,
      );
    }

    if (!createBy.data.name?.trim()) {
      throw new BadDataException("Give the store a name.");
    }

    Service.readRecordColumns(createBy.data as unknown as JSONObject);

    const now: Date = OneUptimeDate.getCurrentDate();

    createBy.data.name = createBy.data.name.trim();
    createBy.data.provider = info.provider;
    createBy.data.family = info.family;
    createBy.data.discoveredFrom = "Manual";
    createBy.data.storeKey = `manual:${ObjectID.generate().toString()}`;
    createBy.data.firstSeenAt = now;
    createBy.data.lastSeenAt = now;

    if (createBy.data.environment !== undefined) {
      createBy.data.environment = Service.readEnvironment(
        createBy.data.environment,
      ) as DataStoreEnvironment;
    }

    (createBy.data as unknown as JSONObject)["sensitivityOverride"] =
      Service.readSensitivityOverride(createBy.data.sensitivityOverride);

    const connectionString: string | null = Service.readConnectionString(
      createBy.data.connectionString,
      info.kind,
    );

    if (connectionString) {
      createBy.data.connectionString = connectionString;
    }

    if (
      info.provider !== DataStoreProvider.SelfManaged &&
      (connectionString || createBy.data.probeConnectionVariable)
    ) {
      throw new BadDataException(
        "Only a self-managed database is scanned with a connection string.",
      );
    }

    return { createBy: createBy, carryForward: undefined };
  }

  @CaptureSpan()
  protected override async onCreateSuccess(
    onCreate: OnCreate<Model>,
    createdItem: Model,
  ): Promise<Model> {
    if (createdItem.projectId && createdItem.id) {
      Promise.resolve()
        .then(async () => {
          await DataStoreLabelRuleEngineService.applyRulesToDataStore(
            createdItem,
          );
        })
        .then(async () => {
          await DataStoreOwnerRuleEngineService.applyRulesToDataStore(
            createdItem,
          );
        })
        .catch((error: Error) => {
          logger.error(
            `Error applying data store rules in DataStoreService.onCreateSuccess: ${error}`,
            {
              projectId: createdItem.projectId?.toString(),
              dataStoreId: createdItem.id?.toString(),
            } as LogAttributes,
          );
        });

      this.writeCreatedFeed(createdItem, onCreate).catch((error: Error) => {
        logger.error(error);
      });

      await queueDataSecurityEvaluation(createdItem.projectId);

      /*
       * A store a probe scans is due for both at once: the probe's claims
       * read only rows with a due time (Utils/Probe/ClaimSetAside), and a
       * new store with none would wait for a set-aside to give it one. Its
       * own try: the store is saved already.
       */
      if (
        RelationIdUtil.readConsistent(
          createdItem as unknown as Record<string, unknown>,
          SCAN_PROBE_KEYS,
          "Scan From Probe",
        )
      ) {
        try {
          await this.makeDueNow({
            dataStoreIds: [createdItem.id],
            dueColumns: [...PROBE_STORE_DUE_COLUMNS],
          });
        } catch (error) {
          logger.error(
            `DataStoreService.onCreateSuccess: could not make a new probe store due: ${error}`,
          );
        }
      }
    }

    return createdItem;
  }

  /*
   * Which of a probe store's collections an update may make claimable again,
   * as the due columns to make due now: the probe claims set a store aside
   * for up to a quarter of an hour at a time while nothing may collect or
   * scan it (Utils/Probe/ClaimSetAside), and turning it back on must not
   * wait for that. Table health watched again, content scanning turned back
   * on, the store unarchived, or given a probe or the variable its probe
   * reads. A project served again has its stores made due by
   * ProjectsServedAgain (#12697).
   */
  public static getDueColumnsMadeClaimable(data: unknown): Array<string> {
    if (!data || typeof data !== "object") {
      return [];
    }

    const written: Record<string, unknown> = data as Record<string, unknown>;
    const dataKeys: Array<string> = Object.keys(written);

    const isEitherMadeClaimable: boolean =
      written["isArchived"] === false ||
      (dataKeys.includes("probeConnectionVariable") &&
        Boolean(written["probeConnectionVariable"])) ||
      (RelationIdUtil.isWritten(dataKeys, SCAN_PROBE_KEYS) &&
        RelationIdUtil.readConsistent(
          written,
          SCAN_PROBE_KEYS,
          "Scan From Probe",
        ) !== null);

    return PROBE_STORE_DUE_COLUMNS.filter((column: string): boolean => {
      return (
        isEitherMadeClaimable ||
        (column === "nextTableHealthCollectionAt" &&
          written["isTableHealthEnabled"] === true) ||
        (column === "nextContentScanAt" &&
          written["isContentScanEnabled"] === true)
      );
    });
  }

  /*
   * Makes these probe stores due now in the columns named, unless they are
   * due already (Utils/Probe/ClaimSetAside, getMakeDueNowStatement): LEAST
   * keeps an earlier due time and every store named is matched, so one a
   * claim is setting aside at this moment is waited for and moved back. A
   * store no probe scans is left as it is: its schedule is the workers'.
   */
  @CaptureSpan()
  public async makeDueNow(data: {
    dataStoreIds: Array<ObjectID>;
    dueColumns: Array<string>;
  }): Promise<void> {
    await this.makeProbeStoresDueNow({
      ids: data.dataStoreIds,
      idColumn: "_id",
      dueColumns: data.dueColumns,
    });
  }

  /*
   * The same for every probe store of these projects: for a project that
   * turns content scanning back on (DataSecuritySettingService).
   */
  @CaptureSpan()
  public async makeDueNowForProjects(data: {
    projectIds: Array<ObjectID>;
    dueColumns: Array<string>;
  }): Promise<void> {
    await this.makeProbeStoresDueNow({
      ids: data.projectIds,
      idColumn: "projectId",
      dueColumns: data.dueColumns,
    });
  }

  private async makeProbeStoresDueNow(data: {
    ids: Array<ObjectID>;
    idColumn: "_id" | "projectId";
    dueColumns: Array<string>;
  }): Promise<void> {
    const dueColumns: Array<string> = data.dueColumns.filter(
      (column: string): boolean => {
        return PROBE_STORE_DUE_COLUMNS.includes(column);
      },
    );

    const parameters: Array<unknown> | null = getMakeDueNowParameters({
      ids: data.ids,
      currentDate: OneUptimeDate.getCurrentDate(),
    });

    if (!parameters || dueColumns.length === 0) {
      return;
    }

    const rows: unknown = await this.getRepository().manager.query(
      getMakeDueNowStatement({
        table: "DataStore",
        dueColumns: dueColumns,
        idColumn: data.idColumn,
        where: `"scanProbeId" IS NOT NULL`,
        probeColumn: "scanProbeId",
      }),
      parameters,
    );

    /*
     * Each probe they are on is told within seconds, for each of the two
     * made due, not at its fallback poll: a store added, or whose scan was
     * turned on, waited up to five minutes for its first (#12511).
     */
    await ProbePendingWorkHints.markProbesPending({
      features: dueColumns.map((column: string): ProbePendingWorkFeature => {
        return PROBE_STORE_DUE_COLUMN_FEATURES[column]!;
      }),
      readProbeIds: async (): Promise<Array<string>> => {
        return readMadeDueProbeIds(rows);
      },
    });
  }

  /*
   * Stores a discovery sweep found again exactly as their rows say: only
   * marked seen, and only those not marked since `notSeenSince` - so a store
   * found every quarter of an hour is written once an hour rather than on
   * every sweep (DataSecurityDiscovery, #12346) - in one statement per
   * thousand rows, pinned to the project. lastSeenAt never moves back, and
   * updatedAt stays: a sighting changes nothing anybody set. Raw SQL on
   * purpose: a sighting is a reading, not an edit, and writes no feed item.
   */
  @CaptureSpan()
  public async markSeen(data: {
    projectId: ObjectID;
    dataStoreIds: Array<ObjectID>;
    seenAt: Date;
    notSeenSince: Date;
  }): Promise<void> {
    for (
      let start: number = 0;
      start < data.dataStoreIds.length;
      start += STORE_BULK_WRITE_BATCH_SIZE
    ) {
      await this.getRepository().manager.query(
        `UPDATE "DataStore"
          SET "lastSeenAt" = $3
          WHERE "projectId" = $1
            AND "_id" = ANY($2::uuid[])
            AND "deletedAt" IS NULL
            AND ("lastSeenAt" IS NULL OR "lastSeenAt" < $4)`,
        [
          data.projectId.toString(),
          idsOf(data.dataStoreIds, start),
          data.seenAt,
          data.notSeenSince,
        ],
      );
    }
  }

  /*
   * Stores a cloud data-security read found exactly as it found them last
   * time: only when their configuration was read moves on -
   * configurationReadAt, and the readAt of the posture the read gave, whose
   * facts are those the row holds already - and they are marked seen, in
   * one statement per thousand rows, pinned to the project
   * (DataSecurityDiscovery.recordCloudReads, #12363). A posture that is not
   * a JSON object is left as it is; lastSeenAt never moves back, and
   * updatedAt stays: a read that found nothing new changes nothing anybody
   * set. Raw SQL on purpose, as markSeen.
   */
  @CaptureSpan()
  public async markConfigurationRead(data: {
    projectId: ObjectID;
    dataStoreIds: Array<ObjectID>;
    readAt: Date;
    // The posture's own readAt, as the read gave it.
    postureReadAt: string;
  }): Promise<void> {
    for (
      let start: number = 0;
      start < data.dataStoreIds.length;
      start += STORE_BULK_WRITE_BATCH_SIZE
    ) {
      await this.getRepository().manager.query(
        `UPDATE "DataStore"
          SET "configurationReadAt" = $3,
            "lastSeenAt" = GREATEST(COALESCE("lastSeenAt", $3), $3),
            "posture" = CASE
              WHEN jsonb_typeof("posture") = 'object'
                THEN jsonb_set("posture", '{readAt}', to_jsonb($4::text))
              ELSE "posture"
            END
          WHERE "projectId" = $1
            AND "_id" = ANY($2::uuid[])
            AND "deletedAt" IS NULL`,
        [
          data.projectId.toString(),
          idsOf(data.dataStoreIds, start),
          data.readAt,
          data.postureReadAt,
        ],
      );
    }
  }

  /*
   * Whether a store of this kind is one OneUptime's workers reach outside
   * OneUptime for, rather than OneUptime's own record of the project's
   * telemetry. A kind OneUptime does not know counts as outside.
   */
  private static isOutsideOneUptime(kind: unknown): boolean {
    const info: DataStoreKindInfo | undefined = getDataStoreKindInfo(
      typeof kind === "string" ? kind : undefined,
    );

    return info?.provider !== DataStoreProvider.OneUptime;
  }

  /*
   * Whether an update writes a store outside OneUptime: it moves a store to
   * such a kind, or one of the stores it writes is one. OneUptime's own
   * writes and a master admin's are never held back, so they are not read.
   */
  private async updateReachesOutsideOneUptime(
    updateBy: UpdateBy<Model>,
  ): Promise<boolean> {
    if (updateBy.props.isRoot || updateBy.props.isMasterAdmin) {
      return false;
    }

    if (
      updateBy.data.kind !== undefined &&
      Service.isOutsideOneUptime(updateBy.data.kind)
    ) {
      return true;
    }

    const rows: Array<Model> = await this.findRowsAndHoldUpdateToThem(
      updateBy,
      { _id: true, kind: true },
    );

    return rows.some((row: Model) => {
      return Service.isOutsideOneUptime(row.kind);
    });
  }

  @CaptureSpan()
  protected override async onBeforeUpdate(
    updateBy: UpdateBy<Model>,
  ): Promise<OnUpdate<Model>> {
    await super.onBeforeUpdate(updateBy);

    // A store outside OneUptime: held back from a trial without a card.
    if (await this.updateReachesOutsideOneUptime(updateBy)) {
      await TrialFeatureGate.assertMayUse({
        projectId: updateBy.props.tenantId,
        feature: TrialHeldBackFeature.DataStores,
        props: updateBy.props,
      });
    }

    const data: JSONObject = updateBy.data as unknown as JSONObject;

    Service.readRecordColumns(data);

    if (data["environment"] !== undefined) {
      data["environment"] = Service.readEnvironment(data["environment"]);
    }

    if (data["sensitivityOverride"] !== undefined) {
      data["sensitivityOverride"] = Service.readSensitivityOverride(
        data["sensitivityOverride"],
      );
    }

    /*
     * A person's connection string is one Data Security can sample with,
     * read for the kind of each store it is saved on (#11140): a search
     * cluster's address on a PostgreSQL store is refused like any other.
     * OneUptime's own writes are Data Observability's (DataObservabilityAPI):
     * Snowflake's, BigQuery's or Databricks' JSON, a ClickHouse or MongoDB
     * URL - read by its workers, never sampled by Data Security, and refused
     * here before, so connecting a known Snowflake store failed.
     */
    let rowsOfConnection: Array<Model> | null = null;

    if (data["connectionString"] !== undefined && !updateBy.props.isRoot) {
      rowsOfConnection = await this.findRowsAndHoldUpdateToThem(updateBy, {
        _id: true,
        projectId: true,
        kind: true,
      });

      let connectionString: string | null = null;

      for (const row of rowsOfConnection) {
        connectionString = Service.readConnectionString(
          data["connectionString"],
          row.kind,
        );
      }

      // Held to no row, the update writes nothing: the text is only trimmed.
      data["connectionString"] =
        rowsOfConnection.length > 0
          ? connectionString
          : Service.readConnectionString(data["connectionString"], undefined, {
              isRoot: true,
            });
    }

    if (data["watchedPaths"] !== undefined) {
      data["watchedPaths"] = normalizeWatchedPaths(data["watchedPaths"]);
    }

    if (data["watchedTables"] !== undefined) {
      data["watchedTables"] = normalizeWatchedDataverseTables(
        data["watchedTables"],
      );
    }

    if (data["name"] !== undefined) {
      const name: string =
        typeof data["name"] === "string" ? data["name"].trim() : "";

      if (!name) {
        throw new BadDataException("Give the store a name.");
      }

      data["name"] = name;
    }

    const decidesChecks: boolean = PEOPLE_SET_COLUMNS_THAT_DECIDE_CHECKS.some(
      (column: string) => {
        return data[column] !== undefined;
      },
    );

    if (!decidesChecks || updateBy.props.isRoot) {
      return { updateBy, carryForward: [] };
    }

    const rows: Array<Model> =
      rowsOfConnection ||
      (await this.findRowsAndHoldUpdateToThem(updateBy, {
        _id: true,
        projectId: true,
      }));

    return {
      updateBy,
      carryForward: rows
        .map((row: Model): ObjectID | undefined => {
          return row.projectId;
        })
        .filter((projectId: ObjectID | undefined): projectId is ObjectID => {
          return Boolean(projectId);
        }),
    };
  }

  /*
   * The stores a delete removes, and the delete held to them, with their
   * open issues: the issues go with the store, so they are read first.
   */
  @CaptureSpan()
  protected override async onBeforeDelete(
    deleteBy: DeleteBy<Model>,
  ): Promise<OnDelete<Model>> {
    const stores: Array<Model> = await this.findRowsAndHoldDeleteToThem(
      deleteBy,
      {
        _id: true,
        projectId: true,
      },
    );
    const carryForward: DeletedStores = {
      stores: stores,
      openIssues: await this.findOpenIssuesOf(stores),
    };

    return {
      deleteBy,
      carryForward: carryForward,
    };
  }

  // The deleted stores' open issues' alerts end with them.
  @CaptureSpan()
  protected override async onDeleteSuccess(
    onDelete: OnDelete<Model>,
    deletedIds: Array<ObjectID>,
  ): Promise<OnDelete<Model>> {
    const carried: DeletedStores | undefined = onDelete.carryForward as
      | DeletedStores
      | undefined;
    const deletedStores: Array<Model> = Service.getRowsDeleted<Model>({
      rows: carried?.stores || [],
      deletedIds: deletedIds,
    });

    /*
     * Their tables went with them: no server matches an event against them
     * again (ProjectCatalogCache).
     */
    await ProjectCatalogs.forgetProjects(
      deletedStores.map((store: Model): ObjectID | undefined => {
        return store.projectId;
      }),
    );

    if (!carried || carried.openIssues.length === 0) {
      return onDelete;
    }

    const deletedStoreIds: Set<string> = new Set(
      deletedStores.map((store: Model): string => {
        return store.id!.toString().toLowerCase();
      }),
    );
    const byProject: Map<
      string,
      { projectId: ObjectID; issues: Array<ClosedDataSecurityIssue> }
    > = new Map();

    for (const issue of carried.openIssues) {
      if (
        !issue.id ||
        !issue.projectId ||
        !issue.dataStoreId ||
        !deletedStoreIds.has(issue.dataStoreId.toString().toLowerCase())
      ) {
        continue;
      }

      const key: string = issue.projectId.toString();
      const group: {
        projectId: ObjectID;
        issues: Array<ClosedDataSecurityIssue>;
      } = byProject.get(key) || { projectId: issue.projectId, issues: [] };

      group.issues.push({ issueId: issue.id, why: DELETED_STORE_WHY });
      byProject.set(key, group);
    }

    for (const group of byProject.values()) {
      // Best effort, and the issues are gone with their Timeline.
      await DataSecurityIssueAlerts.resolveForClosedIssues({
        projectId: group.projectId,
        issues: group.issues,
        noteOnIssue: false,
      });
    }

    return onDelete;
  }

  /*
   * The open issues of these stores, as OneUptime reads them. Best effort:
   * a read that fails is logged, and the delete goes on.
   */
  private async findOpenIssuesOf(
    stores: Array<Model>,
  ): Promise<Array<DataSecurityIssue>> {
    const storeIds: Array<ObjectID> = stores
      .map((store: Model): ObjectID | undefined => {
        return store.id || undefined;
      })
      .filter((id: ObjectID | undefined): id is ObjectID => {
        return Boolean(id);
      });

    if (storeIds.length === 0) {
      return [];
    }

    try {
      return await DataSecurityIssueService.findBy({
        query: {
          dataStoreId: new Includes(storeIds),
          status: DataSecurityIssueStatus.Open,
        },
        select: {
          _id: true,
          projectId: true,
          dataStoreId: true,
        },
        skip: 0,
        limit: LIMIT_MAX,
        props: {
          isRoot: true,
        },
      });
    } catch (error) {
      logger.error(
        "DataSecurity: could not read the open issues of the stores being deleted:",
      );
      logger.error(error);
      return [];
    }
  }

  @CaptureSpan()
  protected override async onUpdateSuccess(
    onUpdate: OnUpdate<Model>,
    updatedItemIds: Array<ObjectID>,
  ): Promise<OnUpdate<Model>> {
    /*
     * A write that may make a probe store collectable or scannable again
     * makes it due now (getDueColumnsMadeClaimable). Its own try: the store
     * is saved already.
     */
    const dueColumns: Array<string> = Service.getDueColumnsMadeClaimable(
      onUpdate.updateBy.data,
    );

    if (updatedItemIds.length > 0 && dueColumns.length > 0) {
      try {
        await this.makeDueNow({
          dataStoreIds: updatedItemIds,
          dueColumns: dueColumns,
        });
      } catch (error) {
        logger.error(
          `DataStoreService.onUpdateSuccess: could not make probe stores due after a write that can make them claimable; their probe picks them up within a quarter of an hour: ${error}`,
        );
      }
    }

    const projectIds: Array<ObjectID> =
      (onUpdate.carryForward as Array<ObjectID> | undefined) || [];
    const seen: Set<string> = new Set();

    for (const projectId of projectIds) {
      if (seen.has(projectId.toString())) {
        continue;
      }

      seen.add(projectId.toString());
      await queueDataSecurityEvaluation(projectId);
    }

    // What a person changed; OneUptime's own writes are root and not recorded.
    if (!onUpdate.updateBy.props.isRoot) {
      await this.writeUpdatedFeed(onUpdate, updatedItemIds).catch(
        (error: Error) => {
          logger.error(error);
        },
      );
    }

    return onUpdate;
  }

  private async writeUpdatedFeed(
    onUpdate: OnUpdate<Model>,
    updatedItemIds: Array<ObjectID>,
  ): Promise<void> {
    const changes: Array<MarkdownText> = describeDataStoreChanges(
      onUpdate.updateBy.data as unknown as JSONObject,
    );

    if (changes.length === 0) {
      return;
    }

    const userId: ObjectID | undefined =
      onUpdate.updateBy.props.userId || undefined;

    for (const dataStoreId of updatedItemIds) {
      const store: Model | null = await this.findOneById({
        id: dataStoreId,
        select: { projectId: true },
        props: { isRoot: true },
      });

      if (!store?.projectId) {
        continue;
      }

      const link: MarkdownText = await this.getDataStoreMarkdownLink(
        store.projectId,
        dataStoreId,
      );
      const byWhom: MarkdownText | null = userId
        ? await UserService.getUserMarkdownString({
            userId: userId,
            projectId: store.projectId,
          })
        : null;

      await DataStoreFeedService.createDataStoreFeedItem({
        dataStoreId: dataStoreId,
        projectId: store.projectId,
        dataStoreFeedEventType: DataStoreFeedEventType.DataStoreUpdated,
        displayColor: Gray500,
        feedInfoInMarkdown: (byWhom
          ? mdText`📝 ${link} was updated by **${byWhom}**.`
          : mdText`📝 ${link} was updated.`
        ).toString(),
        moreInformationInMarkdown: changes
          .map((line: MarkdownText): string => {
            return line.toString();
          })
          .join("\n\n"),
        userId: userId,
      });
    }
  }

  /*
   * Discovery no longer finds the store where it found it (its cloud
   * account, its database product, the service map), so it is archived:
   * kept, with its history, out of everyday lists.
   */
  @CaptureSpan()
  public async writeArchivedFeed(data: {
    projectId: ObjectID;
    dataStoreId: ObjectID;
    discoveredFrom?: string | undefined;
  }): Promise<void> {
    const link: MarkdownText = await this.getDataStoreMarkdownLink(
      data.projectId,
      data.dataStoreId,
    );

    let gone: MarkdownText;

    switch (data.discoveredFrom) {
      case "Cloud inventory":
        gone = mdText`🗄️ ${link} is gone from its cloud account's inventory, so it was archived.`;
        break;
      case "Database product":
        gone = mdText`🗄️ ${link} is no longer a database server in Databases, so it was archived.`;
        break;
      case "Service map":
        gone = mdText`🗄️ ${link} is no longer seen in any service's traces, so it was archived.`;
        break;
      // A store OneUptime declares (DeclaredDataStores): its data is gone.
      case "OneUptime":
        gone = mdText`🗄️ ${link} no longer holds any of this project's data, so it was archived.`;
        break;
      default:
        gone = mdText`🗄️ ${link} is no longer listed by its source, so it was archived.`;
    }

    await DataStoreFeedService.createDataStoreFeedItem({
      dataStoreId: data.dataStoreId,
      projectId: data.projectId,
      dataStoreFeedEventType: DataStoreFeedEventType.DataStoreArchived,
      displayColor: Yellow500,
      feedInfoInMarkdown:
        mdText`${gone} Its history is kept, and it comes back on its own once it is found again.`.toString(),
    });
  }

  // Discovery found an archived store again: it is back among the data stores.
  @CaptureSpan()
  public async writeRestoredFeed(data: {
    projectId: ObjectID;
    dataStoreId: ObjectID;
  }): Promise<void> {
    const link: MarkdownText = await this.getDataStoreMarkdownLink(
      data.projectId,
      data.dataStoreId,
    );

    await DataStoreFeedService.createDataStoreFeedItem({
      dataStoreId: data.dataStoreId,
      projectId: data.projectId,
      dataStoreFeedEventType: DataStoreFeedEventType.DataStoreRestored,
      displayColor: Blue500,
      feedInfoInMarkdown:
        mdText`♻️ ${link} was found again, so it is back among the data stores.`.toString(),
    });
  }

  @CaptureSpan()
  public async getDataStoreName(data: {
    dataStoreId: ObjectID;
  }): Promise<string> {
    const dataStore: Model | null = await this.findOneById({
      id: data.dataStoreId,
      select: {
        name: true,
      },
      props: {
        isRoot: true,
      },
    });

    return dataStore?.name || "";
  }

  @CaptureSpan()
  public async getDataStoreLinkInDashboard(
    projectId: ObjectID,
    dataStoreId: ObjectID,
  ): Promise<URL> {
    const dashboardUrl: URL = await DatabaseConfig.getDashboardUrl();

    return URL.fromString(dashboardUrl.toString()).addRoute(
      `/${projectId.toString()}/data-security/stores/${dataStoreId.toString()}`,
    );
  }

  /*
   * The store's page in Data Observability, where a database it watches is
   * read: for a link while Data Security, whose page the store's owners are
   * on, is switched off on the server.
   */
  @CaptureSpan()
  public async getDataObservabilityDatabaseLinkInDashboard(
    projectId: ObjectID,
    dataStoreId: ObjectID,
  ): Promise<URL> {
    const dashboardUrl: URL = await DatabaseConfig.getDashboardUrl();

    return URL.fromString(dashboardUrl.toString()).addRoute(
      `/${projectId.toString()}/data-observability/stores/${dataStoreId.toString()}`,
    );
  }

  /**
   * "[Data Store customers-prod](https://…)" - the form every feed item uses
   * to name the store it is about.
   */
  @CaptureSpan()
  public async getDataStoreMarkdownLink(
    projectId: ObjectID,
    dataStoreId: ObjectID,
  ): Promise<MarkdownText> {
    const name: string = await this.getDataStoreName({ dataStoreId });
    const link: URL = await this.getDataStoreLinkInDashboard(
      projectId,
      dataStoreId,
    );

    return mdText`[Data Store ${name}](${link.toString()})`;
  }

  private async writeCreatedFeed(
    createdItem: Model,
    onCreate: OnCreate<Model>,
  ): Promise<void> {
    if (!createdItem.projectId || !createdItem.id) {
      return;
    }

    const link: MarkdownText = await this.getDataStoreMarkdownLink(
      createdItem.projectId,
      createdItem.id,
    );
    const createdByUserId: ObjectID | undefined =
      onCreate.createBy.props.userId || undefined;

    await DataStoreFeedService.createDataStoreFeedItem({
      dataStoreId: createdItem.id,
      projectId: createdItem.projectId,
      dataStoreFeedEventType: DataStoreFeedEventType.DataStoreCreated,
      displayColor: Blue500,
      feedInfoInMarkdown: (createdByUserId
        ? mdText`${link} was added by hand.`
        : mdText`${link} was discovered by Data Security.`
      ).toString(),
      userId: createdByUserId,
    });
  }
}

export default new Service();
