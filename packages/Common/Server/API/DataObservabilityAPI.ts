import {
  normalizeWatchedPaths,
  OBJECT_STORE_KINDS,
} from "../../Types/DataObservability/StoragePaths";
import Select from "../Types/Database/Select";
import Query from "../Types/Database/Query";
import DataAsset from "../../Models/DatabaseModels/DataAsset";
import DataAssetFeed, {
  DataAssetFeedEventType,
} from "../../Models/DatabaseModels/DataAssetFeed";
import DataStore from "../../Models/DatabaseModels/DataStore";
import DatabaseServer from "../../Models/DatabaseModels/DatabaseServer";
import Probe from "../../Models/DatabaseModels/Probe";
import DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import Includes from "../../Types/BaseDatabase/Includes";
import SortOrder from "../../Types/BaseDatabase/SortOrder";
import OneUptimeDate from "../../Types/Date";
import {
  DataStoreKind,
  DataStoreKindInfo,
  getDataStoreKindInfo,
} from "../../Types/DataSecurity/DataStoreKind";
import { getUnusedCutoff } from "../../Types/DataObservability/DataAssetReads";
import PositiveNumber from "../../Types/PositiveNumber";
import {
  DataCheckHealthAnswer,
  MAX_DATA_ATTENTION_ITEMS,
} from "../../Types/DataObservability/DataObservabilityAttention";
import DataObservabilityAttentionReader, {
  DataObservabilityAttention,
} from "../Utils/DataObservability/DataObservabilityAttentionReader";
import DataObservabilityAttentionCount from "../Utils/DataObservability/DataObservabilityAttentionCount";
import DataObservabilityIssues from "../Utils/DataObservability/DataObservabilityIssues";
import DataObservabilityReadScope, {
  DataObservabilityScope,
  withConditions,
} from "../Utils/DataObservability/DataObservabilityReadScope";
import {
  DATA_OBSERVABILITY_API_ROUTES,
  DataObservabilityAiAppTable,
  DataObservabilityAttentionCountResponse,
  DataObservabilityBiConnectionSummary,
  DataObservabilityCheckHealthResponse,
  DataObservabilityCollectNowResponse,
  DataObservabilityCollector,
  DataObservabilityConnectStoreResponse,
  DataObservabilityIssuesRequest,
  DataObservabilityIssuesResponse,
  DataObservabilityOverview,
  DataObservabilityOverviewAsset,
  DataObservabilityOverviewChange,
  DataObservabilitySkippedTable,
  DataObservabilityStoragePathStore,
  DataObservabilityStoreSummary,
  DataPipelineCircuitBreakerState,
  MAX_CHECK_HEALTH_IDS,
  SCHEMA_CHANGE_WINDOW_IN_DAYS,
} from "../../Types/DataObservability/DataObservabilityApiTypes";
import {
  readSkippedTables,
  SkippedTable,
} from "../../Types/DataObservability/SkippedTables";
import {
  DATA_CIRCUIT_BREAKER_STOP_STATUS_CODE,
  DataCircuitBreakerVerdict,
  readDataCircuitBreakerRequest,
} from "../../Types/DataObservability/DataCircuitBreaker";
import StatusCode from "../../Types/API/StatusCode";
import DataCircuitBreaker from "../Utils/DataObservability/DataCircuitBreaker";
import Alert from "../../Models/DatabaseModels/Alert";
import AlertService from "../Services/AlertService";
import BadDataException from "../../Types/Exception/BadDataException";
import { JSONObject } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";
import { isReaderLanguage } from "../../Types/ReaderLanguage";
import UserMiddleware from "../Middleware/UserAuthorization";
import DataAssetFeedService from "../Services/DataAssetFeedService";
import DataAssetService, {
  Service as DataAssetServiceType,
} from "../Services/DataAssetService";
import DataStoreService from "../Services/DataStoreService";
import AuditLogService from "../Services/AuditLogService";
import ProjectUsageCache from "../Utils/ProjectProducts/ProjectUsageCache";
import ProbeService from "../Services/ProbeService";
import QueryHelper from "../Types/Database/QueryHelper";
import { AggregateRow } from "../Types/Database/AggregateBy";
import AggregateResultUtil from "../Types/Database/AggregateResultUtil";
import { queueTableHealthCollection } from "../Utils/DataObservability/DataObservabilityJobs";
import DataAlertExplanationReader from "../Utils/DataObservability/DataAlertExplanation";
import DataAlertFeedbackRecorder from "../Utils/DataObservability/DataAlertFeedbackRecorder";
import DataObservabilityQualityReader from "../Utils/DataObservability/DataObservabilityQualityReader";
import WatchedTableLimit from "../Utils/DataObservability/WatchedTableLimit";
import DataCheckAlerts from "../Utils/DataObservability/DataCheckAlerts";
import DataProductSync from "../Utils/DataObservability/DataProductSync";
import DataReconciliationSync from "../Utils/DataObservability/DataReconciliationSync";
import DataCheckFromSentence from "../Utils/DataObservability/DataCheckFromSentence";
import DataTableAnswerer, {
  DataTableAnswer,
  formatDataTableAnswer,
} from "../Utils/DataObservability/DataTableAnswer";
import DataReconciliation from "../../Models/DatabaseModels/DataReconciliation";
import DataReconciliationService from "../Services/DataReconciliationService";
import DataProduct from "../../Models/DatabaseModels/DataProduct";
import DataProductService from "../Services/DataProductService";
import { DataProductStatus } from "../../Types/DataObservability/DataProductFreshness";
import { renderDataProductBadge } from "../../Types/DataObservability/DataProductBadge";
import logger from "../Utils/Logger";
import crypto from "crypto";
import DataCheck from "../../Models/DatabaseModels/DataCheck";
import DataCheckService from "../Services/DataCheckService";
import { isValidProbeConnectionVariable } from "../Utils/DataSecurity/DataSecurityProbeScan";
import { DATA_OBSERVABILITY_KINDS } from "../Utils/DataObservability/DataObservabilityEngines";
import DataBiSync from "../Utils/DataObservability/Bi/DataBiSync";
import DataBiRefreshAlerts from "../Utils/DataObservability/Bi/DataBiRefreshAlerts";
import DataWarehouseSpendSummary from "../Utils/DataObservability/DataWarehouseSpendSummary";
import DataTableDashboards from "../Utils/DataObservability/Bi/DataTableDashboards";
import DataTableSensitivity from "../Utils/DataObservability/DataTableSensitivity";
import DataTableLineageReader, {
  DataLineageReadable,
} from "../Utils/DataObservability/DataTableLineage";
import DataTableLineageAnswerer, {
  DataTableLineageAnswer,
  formatDataTableLineageAnswer,
} from "../Utils/DataObservability/DataTableLineageAnswer";
import DataAlertLineageReader from "../Utils/DataObservability/DataAlertLineage";
import DataLineageMapReader from "../Utils/DataObservability/DataLineageMap";
import {
  DataLineageMap,
  DataLineageMapRequest,
  MAX_DATA_LINEAGE_MAP_BI_TOOLS,
  readDataLineageMapRequest,
} from "../../Types/DataObservability/DataLineageMap";
import {
  DataLineageExpandRequest,
  DataLineageExpansion,
  readDataLineageExpandRequest,
} from "../../Types/DataObservability/DataLineageExpansion";
import {
  DEFAULT_DATA_PIPELINE_LINEAGE_DEPTH,
  DataAlertLineageAnswer,
  DataTableLineage,
  readDataLineageDepth,
} from "../../Types/DataObservability/DataTableLineage";
import TableHealthIngest from "../Utils/DataObservability/TableHealthIngest";
import DataTableErrors from "../Utils/DataObservability/DataTableErrors";
import DataAiAppTables from "../Utils/DataObservability/DataAiAppTables";
import DataCheckApply from "../Utils/DataObservability/DataCheckApply";
import DataSourceSuggestions, {
  isStoreConnected,
} from "../Utils/DataObservability/DataSourceSuggestions";
import DataBiConnection from "../../Models/DatabaseModels/DataBiConnection";
import DataBiConnectionService from "../Services/DataBiConnectionService";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../Utils/Express";
import Response from "../Utils/Response";
import BaseAPI from "./BaseAPI";
import CommonAPI from "./CommonAPI";
import TrialFeatureGate, {
  TrialHeldBackFeature,
} from "../Utils/Billing/TrialFeatureGate";
import ServerProductRoutes from "../Utils/ServerProducts/ServerProductRoutes";
import ProductKey from "../../Types/Product/ProductKey";
import {
  DATA_OBSERVABILITY_CONNECT_PERMISSIONS,
  DATA_OBSERVABILITY_OPERATE_PERMISSIONS,
  DATA_OBSERVABILITY_READ_PERMISSIONS,
} from "../Utils/DataObservability/DataObservabilityPermissions";
import DataObservabilityStoreSettings, {
  DATABASE_NOT_FOUND_MESSAGE,
  DATA_OBSERVABILITY_FOUND_FROM,
  getDataObservabilityCollector,
} from "../Utils/DataObservability/DataObservabilityStoreSettings";
import DataObservabilityDatabaseAgents, {
  DatabaseAgentOfServer,
  getDatabaseAgentEngineOfKind,
  getDatabaseAgentStateForStore,
} from "../Utils/DataObservability/DataObservabilityDatabaseAgents";

/*
 * DATA OBSERVABILITY'S OWN ROUTES, BESIDE THE DATA ASSET CRUD ROUTES.
 *
 *  - the Overview's figures and the watched stores with how their last
 *    collection went, for anyone who may read data assets - with what
 *    needs someone now, worst first (DataObservabilityAttentionReader),
 *    naming only the alerts its reader may see;
 *  - how many things need someone now, counted from what each record
 *    keeps (DataObservabilityAttentionCount): the menu's count beside
 *    Overview, for the same people;
 *  - a page of what needs someone, filtered by kind, database, owner and
 *    whether anyone was told (DataObservabilityIssues): the Issues page,
 *    for the same people;
 *  - how each of a page of checks stands now - passing, failing or could
 *    not run - for the same people, by the same alerts;
 *  - Collect Now on a store, for anyone who may edit data assets;
 *  - a data check's alert monitor kept in step with it, and Run Now on a
 *    check, for the same people - the monitor made with their own
 *    permissions;
 *  - a data product's monitor and SLO kept in step with it, and a new
 *    secret for its badge, for the same people;
 *  - a reconciliation's two checks and its monitor kept in step with it,
 *    and Run Now on it, for the same people;
 *  - a check written by OneUptime AI from a rule in a sentence, to review,
 *    for the same people;
 *  - whether a table is fresh, as one answer (DataTableAnswer), for anyone
 *    who may read data assets and their API keys - what the MCP server's
 *    get_data_table_freshness tool asks;
 *  - a pipeline's circuit breaker (DataCircuitBreaker, #6548): go, or stop
 *    with why, for the tables a pipeline reads, asked by a pipeline step
 *    with an API key before it runs - and how a pipeline's breaker stands,
 *    for its page - for the same people and their API keys;
 *  - a table's lineage several steps each way, with how each table on it
 *    is now (DataTableLineage), for the same people and their API keys -
 *    what a table's Lineage tab draws - and the same told in words,
 *    problems first, for a table named as for its freshness
 *    (DataTableLineageAnswer): what the MCP server's get_data_table_lineage
 *    tool asks;
 *  - the project's lineage map (DataLineageMap): every flow it has seen,
 *    services, tables, pipelines and dashboards - or the flows of one
 *    database, or of what a search of the whole project names - for the
 *    same people and their API keys: what the Lineage Map page draws;
 *  - a data product's "data as of" badge, for anyone with its secret, so it
 *    can be embedded where nobody signs in to OneUptime;
 *  - Connect a database, for those who may create data assets.
 *
 * Every read of tables, checks and pipelines here is narrowed by the
 * caller's grants as the generic routes narrow them - a role limited to
 * what its members own, or to some labels, answers about those records only,
 * its counts counting the rows its lists show (DataObservabilityReadScope,
 * #6553) - and a route about one table or check answers only for one the
 * caller may read, or change. The lineage routes read through readers that
 * narrow every row they read the same way (scopeDataLineageReader, #9526):
 * a table or pipeline the caller may not read is not drawn, not named on
 * an arrow and not counted, and a drawing about one is not found.
 *
 * A data store is Data Security's record, readable by the Security tiers
 * only, so these read stores as OneUptime and hand back only what table
 * health needs - a name, a kind, how the last collection went - never a
 * store's findings or connection string; a caller whose reads are narrowed
 * sees the stores holding a table they may read. A store connected from here is
 * watched for table health and not content-scanned: Data Observability
 * reads the catalog, so that no value leaves the database, and turning content scans
 * on is Data Security's call.
 */

/*
 * Who reads, operates and connects Data Observability, with its own levels
 * (Utils/DataObservability/DataObservabilityPermissions).
 */
const READ_PERMISSIONS: Array<Permission> = DATA_OBSERVABILITY_READ_PERMISSIONS;
const OPERATE_PERMISSIONS: Array<Permission> =
  DATA_OBSERVABILITY_OPERATE_PERMISSIONS;
const CONNECT_PERMISSIONS: Array<Permission> =
  DATA_OBSERVABILITY_CONNECT_PERMISSIONS;

const NO_WAY_IN_MESSAGE: string =
  "Give a connection string, choose a probe that holds one in an environment variable, or choose a Database Agent that reaches the database.";

// The kinds Data Observability collects today.
export const COLLECTABLE_KINDS: ReadonlyArray<DataStoreKind> = [
  ...DATA_OBSERVABILITY_KINDS,
];

const MAX_STORES: number = 500;
const MAX_ASSETS_READ: number = 50_000;
const OVERVIEW_LIST_LENGTH: number = 10;

// What needs someone now, with what it was worked out from (readAttentionState).
export interface DataObservabilityAttentionState {
  scope: DataObservabilityScope;
  stores: Array<DataObservabilityStoreSummary>;
  // Every late table its reader may read, most overdue first.
  lateAssets: Array<DataObservabilityOverviewAsset>;
  attention: DataObservabilityAttention;
}

// The Overview's figures of the tables its reader may read (countTables).
export interface DataObservabilityTableCounts {
  // Not dropped.
  assetCount: number;
  droppedAssetCount: number;
  // Not dropped, and unread since the unused cutoff (isDataAssetUnused), and how big.
  unusedAssetCount: number;
  unusedSizeInBytes: number;
}

// How many of these late tables each database holds, by its id.
const countLateTablesOfEachStore: (
  lateTables: Array<DataObservabilityOverviewAsset>,
) => Map<string, number> = (
  lateTables: Array<DataObservabilityOverviewAsset>,
): Map<string, number> => {
  const counts: Map<string, number> = new Map();

  for (const table of lateTables) {
    if (!table.dataStoreId) {
      continue;
    }

    const key: string = table.dataStoreId.toLowerCase();
    counts.set(key, (counts.get(key) || 0) + 1);
  }

  return counts;
};

// The events of a table's timeline the Overview counts as schema changes.
export const SCHEMA_CHANGE_EVENTS: Array<DataAssetFeedEventType> = [
  DataAssetFeedEventType.ColumnAdded,
  DataAssetFeedEventType.ColumnRemoved,
  DataAssetFeedEventType.ColumnRenamed,
  DataAssetFeedEventType.ColumnTypeChanged,
  DataAssetFeedEventType.ColumnNullabilityChanged,
];

export default class DataObservabilityAPI extends BaseAPI<
  DataAsset,
  DataAssetServiceType
> {
  public constructor() {
    super(DataAsset, DataAssetService);

    this.post(
      DATA_OBSERVABILITY_API_ROUTES.overview,
      READ_PERMISSIONS,
      async (
        projectId: ObjectID,
        _req: ExpressRequest,
        props: DatabaseCommonInteractionProps,
      ) => {
        // The alerts it names are the ones its reader may see.
        return (await DataObservabilityAPI.getOverview(
          projectId,
          props,
        )) as unknown as JSONObject;
      },
    );

    /*
     * How many things need someone now: the menu's count beside Overview,
     * drawn on every Data Observability page - counted, never read row by
     * row (DataObservabilityAttentionCount).
     */
    this.post(
      DATA_OBSERVABILITY_API_ROUTES.attentionCount,
      READ_PERMISSIONS,
      async (
        projectId: ObjectID,
        _req: ExpressRequest,
        props: DatabaseCommonInteractionProps,
      ) => {
        const response: DataObservabilityAttentionCountResponse = {
          count: await DataObservabilityAttentionCount.count({
            projectId,
            now: OneUptimeDate.getCurrentDate(),
            scope: await DataObservabilityReadScope.get(projectId, props),
          }),
        };

        return response as unknown as JSONObject;
      },
    );

    // A page of what needs someone, worst first, filtered: the Issues page.
    this.post(
      DATA_OBSERVABILITY_API_ROUTES.issues,
      READ_PERMISSIONS,
      async (
        projectId: ObjectID,
        req: ExpressRequest,
        props: DatabaseCommonInteractionProps,
      ) => {
        return (await DataObservabilityAPI.getIssues(
          projectId,
          (req.body || {}) as JSONObject,
          props,
        )) as unknown as JSONObject;
      },
    );

    this.post(
      DATA_OBSERVABILITY_API_ROUTES.checkHealth,
      READ_PERMISSIONS,
      async (
        projectId: ObjectID,
        req: ExpressRequest,
        props: DatabaseCommonInteractionProps,
      ) => {
        return (await DataObservabilityAPI.getCheckHealth(
          projectId,
          (req.body || {}) as JSONObject,
          props,
        )) as unknown as JSONObject;
      },
    );

    this.post(
      DATA_OBSERVABILITY_API_ROUTES.quality,
      READ_PERMISSIONS,
      async (projectId: ObjectID) => {
        return (await DataObservabilityQualityReader.read(
          projectId,
          OneUptimeDate.getCurrentDate(),
        )) as unknown as JSONObject;
      },
    );

    this.post(
      DATA_OBSERVABILITY_API_ROUTES.watchedTables,
      READ_PERMISSIONS,
      async (projectId: ObjectID) => {
        return (await WatchedTableLimit.read(
          projectId,
        )) as unknown as JSONObject;
      },
    );

    this.post(
      DATA_OBSERVABILITY_API_ROUTES.storeWatch(":id"),
      OPERATE_PERMISSIONS,
      async (
        projectId: ObjectID,
        req: ExpressRequest,
        props: DatabaseCommonInteractionProps,
      ) => {
        const store: DataStore = await DataObservabilityAPI.readStore(
          projectId,
          req,
        );
        const isWatched: boolean =
          ((req.body || {}) as JSONObject)["isWatched"] === true;

        await DataStoreService.updateColumnsByIdWithoutHooks({
          id: store.id!,
          data: {
            isTableHealthEnabled: isWatched,
            ...(isWatched
              ? { nextTableHealthCollectionAt: OneUptimeDate.getCurrentDate() }
              : {}),
          } as never,
        });

        /*
         * Written round the hooks, so recorded here: who started or stopped
         * watching the store's tables. When it is collected next is
         * OneUptime's own.
         */
        await AuditLogService.recordUpdate({
          model: new DataStore(),
          before: store,
          updatedFields: { isTableHealthEnabled: isWatched },
          itemId: store.id!,
          props,
        });

        return {};
      },
      { allowsApiKey: false, connectsToStore: true },
    );

    this.post(
      DATA_OBSERVABILITY_API_ROUTES.alertExplanation(":id"),
      READ_PERMISSIONS,
      async (
        projectId: ObjectID,
        req: ExpressRequest,
        props: DatabaseCommonInteractionProps,
      ) => {
        const alertId: ObjectID = DataObservabilityAPI.readId(req);

        /*
         * Explained only to someone who may read the alert: a private alert
         * is its owners' and the project's admins', and a grant limited to
         * labels or to what its members own reads only those alerts.
         */
        const alert: Alert | null = await AlertService.findOneBy({
          query: { _id: alertId, projectId },
          select: { _id: true },
          props,
        });

        if (!alert?.id) {
          throw new BadDataException("Alert not found.");
        }

        return {
          explanation: (await DataAlertExplanationReader.read({
            projectId,
            alertId,
            // Of the tables and pipelines they may read alone, as its Lineage card (#9562).
            reader: props,
          })) as unknown as JSONObject,
        };
      },
    );

    this.post(
      DATA_OBSERVABILITY_API_ROUTES.alertFeedback(":id"),
      OPERATE_PERMISSIONS,
      async (
        projectId: ObjectID,
        req: ExpressRequest,
        props: DatabaseCommonInteractionProps,
      ) => {
        const body: JSONObject = (req.body || {}) as JSONObject;

        await DataAlertFeedbackRecorder.record({
          projectId,
          alertId: DataObservabilityAPI.readId(req),
          userId: props.userId || null,
          // The alert it resolves is theirs in the audit log.
          props: props,
          ...(typeof body["feedback"] === "string"
            ? { feedback: body["feedback"] }
            : {}),
          ...(typeof body["isCauseConfirmed"] === "boolean"
            ? { isCauseConfirmed: body["isCauseConfirmed"] }
            : {}),
        });

        return {};
      },
    );

    this.post(
      DATA_OBSERVABILITY_API_ROUTES.stores,
      READ_PERMISSIONS,
      async (
        projectId: ObjectID,
        _req: ExpressRequest,
        props: DatabaseCommonInteractionProps,
      ) => {
        return {
          stores: (await DataObservabilityAPI.getStoreSummaries(
            projectId,
            OneUptimeDate.getCurrentDate(),
            await DataObservabilityReadScope.get(projectId, props),
          )) as unknown as Array<JSONObject>,
        };
      },
    );

    this.post(
      DATA_OBSERVABILITY_API_ROUTES.biConnections,
      READ_PERMISSIONS,
      async (projectId: ObjectID) => {
        const found: Array<DataBiConnection> =
          await DataBiConnectionService.findBy({
            query: { projectId },
            select: {
              _id: true,
              name: true,
              tool: true,
              dashboardCount: true,
            },
            sort: { name: SortOrder.Ascending },
            limit: MAX_DATA_LINEAGE_MAP_BI_TOOLS,
            skip: 0,
            props: { isRoot: true },
          });
        const biConnections: Array<DataObservabilityBiConnectionSummary> = found
          .filter((connection: DataBiConnection): boolean => {
            return Boolean(connection.id);
          })
          .map(
            (
              connection: DataBiConnection,
            ): DataObservabilityBiConnectionSummary => {
              return {
                dataBiConnectionId: connection.id!.toString(),
                name: connection.name || "",
                tool: connection.tool || null,
                dashboardCount: connection.dashboardCount || 0,
              };
            },
          );

        return {
          biConnections: biConnections as unknown as Array<JSONObject>,
        };
      },
    );

    this.post(
      DATA_OBSERVABILITY_API_ROUTES.collectNow(":id"),
      OPERATE_PERMISSIONS,
      async (projectId: ObjectID, req: ExpressRequest) => {
        const store: DataStore = await DataObservabilityAPI.readStore(
          projectId,
          req,
        );
        const requestedAt: Date = OneUptimeDate.getCurrentDate();

        await DataStoreService.updateColumnsByIdWithoutHooks({
          id: store.id!,
          data: {
            nextTableHealthCollectionAt: requestedAt,
            // Asked for by hand: every table the database refused is asked again at once (#9541).
            tableHealthSkippedTables: null,
          } as never,
        });

        // A probe's or a Database Agent's store is picked up at its next poll.
        if (
          getDataObservabilityCollector(store) ===
          DataObservabilityCollector.OneUptime
        ) {
          await queueTableHealthCollection({
            projectId,
            dataStoreId: store.id!,
          });
        }

        // The page waits for the store's attemptedAt to pass it: the collection asked for has ended.
        const response: DataObservabilityCollectNowResponse = {
          requestedAt: requestedAt.toISOString(),
        };

        return response as unknown as JSONObject;
      },
      { allowsApiKey: false, connectsToStore: true },
    );

    this.post(
      DATA_OBSERVABILITY_API_ROUTES.checkApply,
      OPERATE_PERMISSIONS,
      async (
        projectId: ObjectID,
        req: ExpressRequest,
        props: DatabaseCommonInteractionProps,
      ) => {
        const body: JSONObject = (req.body || {}) as JSONObject;

        return (await DataCheckApply.apply({
          projectId,
          manifest: body["manifest"],
          isDryRun: body["isDryRun"] === true,
          shouldPrune: body["shouldPrune"] === true,
          props,
        })) as unknown as JSONObject;
      },
      { allowsApiKey: true, connectsToStore: true },
    );

    this.post(
      DATA_OBSERVABILITY_API_ROUTES.checkAlert(":id"),
      OPERATE_PERMISSIONS,
      async (
        projectId: ObjectID,
        req: ExpressRequest,
        props: DatabaseCommonInteractionProps,
      ) => {
        const checkId: ObjectID = DataObservabilityAPI.readId(req);

        await DataObservabilityAPI.assertCanChangeCheck(
          projectId,
          checkId,
          props,
        );

        return (await DataCheckAlerts.sync({
          projectId,
          checkId,
          props,
        })) as unknown as JSONObject;
      },
    );

    this.post(
      DATA_OBSERVABILITY_API_ROUTES.dataProductSync(":id"),
      OPERATE_PERMISSIONS,
      async (
        projectId: ObjectID,
        req: ExpressRequest,
        props: DatabaseCommonInteractionProps,
      ) => {
        return (await DataProductSync.sync({
          projectId,
          dataProductId: DataObservabilityAPI.readId(req),
          props,
        })) as unknown as JSONObject;
      },
      { allowsApiKey: false, connectsToStore: true },
    );

    this.post(
      DATA_OBSERVABILITY_API_ROUTES.checkSuggest,
      OPERATE_PERMISSIONS,
      async (
        projectId: ObjectID,
        req: ExpressRequest,
        props: DatabaseCommonInteractionProps,
      ) => {
        const body: JSONObject = (req.body || {}) as JSONObject;
        const dataAssetId: string = String(body["dataAssetId"] || "");

        if (!ObjectID.isValidUUID(dataAssetId)) {
          throw new BadDataException("Choose the table the check reads.");
        }

        await DataObservabilityAPI.assertCanReadTable(
          projectId,
          new ObjectID(dataAssetId),
          props,
        );

        return (await DataCheckFromSentence.draft({
          projectId,
          userId: props.userId,
          dataAssetId: new ObjectID(dataAssetId),
          sentence:
            typeof body["sentence"] === "string" ? body["sentence"] : "",
          /*
           * The language the person reads OneUptime in (#7220): kept only
           * when it is a code the Dashboard is read in, so nothing else
           * sent here ever reaches the prompt. Anything else is English.
           */
          language: isReaderLanguage(body["language"])
            ? (body["language"] as string)
            : undefined,
        })) as unknown as JSONObject;
      },
      { allowsApiKey: false, connectsToStore: true },
    );

    this.post(
      DATA_OBSERVABILITY_API_ROUTES.tableFreshness,
      READ_PERMISSIONS,
      async (
        projectId: ObjectID,
        req: ExpressRequest,
        props: DatabaseCommonInteractionProps,
      ) => {
        const body: JSONObject = (req.body || {}) as JSONObject;
        const reference: string =
          typeof body["table"] === "string" ? body["table"].trim() : "";

        if (!reference) {
          throw new BadDataException(
            "Name the table: its schema.table key, its name, or its ID.",
          );
        }

        const now: Date = OneUptimeDate.getCurrentDate();
        const answers: Array<JSONObject> = [];
        const scope: DataObservabilityScope =
          await DataObservabilityReadScope.get(projectId, props);
        const readable: DataLineageReadable | null =
          DataTableLineageReader.getNamedReadable(scope);
        const tables: Array<DataAsset> = await DataTableAnswerer.findTables(
          projectId,
          reference,
        );
        // Only the tables the person, or key, who asked may read (#6553).
        const readableIds: Set<string> | null = readable
          ? await readable.readableTableIds(
              tables
                .map((table: DataAsset): string => {
                  return table.id?.toString() || "";
                })
                .filter(Boolean),
            )
          : null;

        for (const table of tables.filter((table: DataAsset): boolean => {
          return !readableIds || readableIds.has(table.id?.toString() || "");
        })) {
          /*
           * Its alerts as the person who asked may see them, and its
           * writers and dashboards as they may read pipelines and tables
           * (DataTableAnswer, #9562).
           */
          const answer: DataTableAnswer | null = await DataTableAnswerer.answer(
            projectId,
            table.id!,
            now,
            props,
            readable,
          );

          if (answer) {
            answers.push({
              ...(answer as unknown as JSONObject),
              answer: formatDataTableAnswer(answer, now),
            });
          }
        }

        return { tables: answers } as unknown as JSONObject;
      },
      /*
       * Read-only, so the MCP server's tool answers an agent signed in with
       * a project API key too: its alerts as the key may see them.
       */
      { allowsApiKey: true },
    );

    /*
     * The circuit breaker (#6548): should a pipeline run, given the tables
     * it reads? A pipeline step asks before it runs, with a project API
     * key, and is told go, or stop with why (DataCircuitBreaker). It
     * decides from what is known - the tables its caller may read, their
     * checks as their alerts stand and how fresh they are - so it is a
     * read, and a request that names a pipeline keeps its answer on the
     * pipeline as the pipeline's own report, as its runs' events are kept.
     * While Data Observability is switched off it answers go and keeps
     * nothing: switching a product off never stops what runs elsewhere.
     */
    this.post(
      DATA_OBSERVABILITY_API_ROUTES.circuitBreaker,
      READ_PERMISSIONS,
      async (
        projectId: ObjectID,
        req: ExpressRequest,
        props: DatabaseCommonInteractionProps,
      ) => {
        return (await DataCircuitBreaker.check({
          projectId,
          request: readDataCircuitBreakerRequest(req.body),
          props,
          now: OneUptimeDate.getCurrentDate(),
        })) as unknown as JSONObject;
      },
      {
        allowsApiKey: true,
        // A stop is HTTP 412 when the step asks for it, so curl -f fails the step.
        getStatusCode: (answer: JSONObject, req: ExpressRequest) => {
          return ((req.body || {}) as JSONObject)["failWithStatusCode"] ===
            true && answer["verdict"] === DataCircuitBreakerVerdict.Stop
            ? DATA_CIRCUIT_BREAKER_STOP_STATUS_CODE
            : null;
        },
      },
    );

    // How a pipeline's circuit breaker stands: its reasons narrowed to the tables its reader may read.
    this.post(
      DATA_OBSERVABILITY_API_ROUTES.pipelineCircuitBreaker(":id"),
      READ_PERMISSIONS,
      async (
        projectId: ObjectID,
        req: ExpressRequest,
        props: DatabaseCommonInteractionProps,
      ) => {
        const state: DataPipelineCircuitBreakerState | null =
          await DataCircuitBreaker.readState({
            projectId,
            dataPipelineId: DataObservabilityAPI.readId(req),
            props,
          });

        if (!state) {
          throw new BadDataException("Pipeline not found.");
        }

        return state as unknown as JSONObject;
      },
      { allowsApiKey: true },
    );

    this.post(
      DATA_OBSERVABILITY_API_ROUTES.biSync(":id"),
      CONNECT_PERMISSIONS,
      async (projectId: ObjectID, req: ExpressRequest) => {
        const connection: DataBiConnection | null =
          await DataBiConnectionService.findOneBy({
            query: { _id: DataObservabilityAPI.readId(req), projectId },
            select: { _id: true },
            props: { isRoot: true },
          });

        if (!connection?.id) {
          throw new BadDataException("No such BI tool in this project.");
        }

        return (await DataBiSync.syncConnection(
          connection.id,
        )) as unknown as JSONObject;
      },
      { allowsApiKey: false, connectsToStore: true },
    );

    this.post(
      DATA_OBSERVABILITY_API_ROUTES.biRefreshAlert(":id"),
      OPERATE_PERMISSIONS,
      async (
        projectId: ObjectID,
        req: ExpressRequest,
        props: DatabaseCommonInteractionProps,
      ) => {
        return (await DataBiRefreshAlerts.sync({
          projectId,
          dataBiConnectionId: DataObservabilityAPI.readId(req),
          props,
        })) as unknown as JSONObject;
      },
    );

    this.post(
      DATA_OBSERVABILITY_API_ROUTES.spendSummary,
      READ_PERMISSIONS,
      async (projectId: ObjectID) => {
        return (await DataWarehouseSpendSummary.read(
          projectId,
          OneUptimeDate.getCurrentDate(),
        )) as unknown as JSONObject;
      },
    );

    this.post(
      DATA_OBSERVABILITY_API_ROUTES.tableDashboards,
      READ_PERMISSIONS,
      async (
        projectId: ObjectID,
        req: ExpressRequest,
        props: DatabaseCommonInteractionProps,
      ) => {
        const body: JSONObject = (req.body || {}) as JSONObject;
        const dataAssetId: string =
          typeof body["dataAssetId"] === "string" ? body["dataAssetId"] : "";

        if (!ObjectID.isValidUUID(dataAssetId)) {
          throw new BadDataException("Name the table by its ID.");
        }

        await DataObservabilityAPI.assertCanReadTable(
          projectId,
          new ObjectID(dataAssetId),
          props,
        );

        return {
          dashboards: await DataTableDashboards.find({
            projectId,
            dataAssetId: new ObjectID(dataAssetId),
            // Reached only through the tables they may read (#9562).
            readable: DataTableLineageReader.getNamedReadable(
              await DataObservabilityReadScope.get(projectId, props),
            ),
          }),
        } as unknown as JSONObject;
      },
    );

    this.post(
      DATA_OBSERVABILITY_API_ROUTES.tableLineage,
      READ_PERMISSIONS,
      async (
        projectId: ObjectID,
        req: ExpressRequest,
        props: DatabaseCommonInteractionProps,
      ) => {
        const body: JSONObject = (req.body || {}) as JSONObject;
        const dataAssetId: string =
          typeof body["dataAssetId"] === "string" ? body["dataAssetId"] : "";

        if (!ObjectID.isValidUUID(dataAssetId)) {
          throw new BadDataException("Name the table by its ID.");
        }

        // Its tables' open alerts as the person who asked may see them.
        const lineage: DataTableLineage | null =
          await DataTableLineageReader.read({
            projectId,
            dataAssetId: new ObjectID(dataAssetId),
            depth: readDataLineageDepth(body["depth"]),
            now: OneUptimeDate.getCurrentDate(),
            reader: props,
            // The columns each arrow carries only when asked: the Lineage tab's column picker.
            withColumns: body["withColumns"] === true,
          });

        if (!lineage) {
          throw new BadDataException("Table not found.");
        }

        return lineage as unknown as JSONObject;
      },
      // Read-only, so a build in CI can ask what a change reaches.
      { allowsApiKey: true },
    );

    /*
     * The project's lineage map: every flow it has seen, newest first, as
     * many as one map draws - which services write and read which tables,
     * what each table is built from, the pipelines that load them and the
     * dashboards built on them - or, asked for, the flows of one database's
     * tables, or of what a search of the whole project names (#6547). Only
     * the tables and pipelines the person who asked may read (#9526), and
     * open alerts as they may see them.
     */
    this.post(
      DATA_OBSERVABILITY_API_ROUTES.lineageMap,
      READ_PERMISSIONS,
      async (
        projectId: ObjectID,
        req: ExpressRequest,
        props: DatabaseCommonInteractionProps,
      ) => {
        const request: DataLineageMapRequest | string =
          readDataLineageMapRequest(req.body);

        if (typeof request === "string") {
          throw new BadDataException(request);
        }

        const map: DataLineageMap = await DataLineageMapReader.read({
          projectId,
          now: OneUptimeDate.getCurrentDate(),
          reader: props,
          request,
        });

        return map as unknown as JSONObject;
      },
      // Read-only, so a script or an agent can ask what depends on what.
      { allowsApiKey: true },
    );

    /*
     * The next tables a card of a lineage diagram does not draw - a table's
     * card, or a pipeline's own on its drawing - with the arrows between
     * them and what is drawn: what pressing a card's count asks, so the
     * diagram grows where it is. Their open alerts are counted as the
     * person who asked may see them, as the drawing's own were.
     */
    this.post(
      DATA_OBSERVABILITY_API_ROUTES.lineageExpand,
      READ_PERMISSIONS,
      async (
        projectId: ObjectID,
        req: ExpressRequest,
        props: DatabaseCommonInteractionProps,
      ) => {
        const request: DataLineageExpandRequest | string =
          readDataLineageExpandRequest(req.body);

        if (typeof request === "string") {
          throw new BadDataException(request);
        }

        const expansion: DataLineageExpansion | null =
          await DataTableLineageReader.expand({
            projectId,
            request,
            now: OneUptimeDate.getCurrentDate(),
            reader: props,
          });

        if (!expansion) {
          throw new BadDataException(
            request.nodeId.startsWith("pipeline:")
              ? "Pipeline not found."
              : "Table not found.",
          );
        }

        return expansion as unknown as JSONObject;
      },
      { allowsApiKey: true },
    );

    /*
     * A table's lineage told in words, problems first - what the MCP
     * server's get_data_table_lineage asks. The table is named as for its
     * freshness: schema.table, its name alone, or its ID; a name several
     * databases share answers with each.
     */
    this.post(
      DATA_OBSERVABILITY_API_ROUTES.tableLineageAnswer,
      READ_PERMISSIONS,
      async (
        projectId: ObjectID,
        req: ExpressRequest,
        props: DatabaseCommonInteractionProps,
      ) => {
        const body: JSONObject = (req.body || {}) as JSONObject;
        const reference: string =
          typeof body["table"] === "string" ? body["table"].trim() : "";

        if (!reference) {
          throw new BadDataException(
            "Name the table: its schema.table key, its name, or its ID.",
          );
        }

        const depth: number = readDataLineageDepth(body["depth"]);
        const now: Date = OneUptimeDate.getCurrentDate();
        // Its tables' open alerts as the person, or API key, who asked may see them.
        const answers: Array<DataTableLineageAnswer> =
          await DataTableLineageAnswerer.answer({
            projectId,
            reference,
            depth,
            now,
            reader: props,
          });

        return {
          depth,
          tables: answers.map((answer: DataTableLineageAnswer): JSONObject => {
            return {
              ...(answer as unknown as JSONObject),
              answer: formatDataTableLineageAnswer(answer, now),
            };
          }),
        } as unknown as JSONObject;
      },
      { allowsApiKey: true },
    );

    // A pipeline's lineage: the tables it reads and writes, a step each way unless asked for more.
    this.post(
      DATA_OBSERVABILITY_API_ROUTES.pipelineLineage,
      READ_PERMISSIONS,
      async (
        projectId: ObjectID,
        req: ExpressRequest,
        props: DatabaseCommonInteractionProps,
      ) => {
        const body: JSONObject = (req.body || {}) as JSONObject;
        const dataPipelineId: string =
          typeof body["dataPipelineId"] === "string"
            ? body["dataPipelineId"]
            : "";

        if (!ObjectID.isValidUUID(dataPipelineId)) {
          throw new BadDataException("Name the pipeline by its ID.");
        }

        // Its tables' open alerts as the person who asked may see them.
        const lineage: DataTableLineage | null =
          await DataTableLineageReader.readPipeline({
            projectId,
            dataPipelineId: new ObjectID(dataPipelineId),
            depth: readDataLineageDepth(
              body["depth"],
              DEFAULT_DATA_PIPELINE_LINEAGE_DEPTH,
            ),
            now: OneUptimeDate.getCurrentDate(),
            reader: props,
            // The columns its arrows carry only when asked: its page's column picker (#6854).
            withColumns: body["withColumns"] === true,
          });

        if (!lineage) {
          throw new BadDataException("Pipeline not found.");
        }

        return lineage as unknown as JSONObject;
      },
      { allowsApiKey: true },
    );

    /*
     * A data alert's lineage, with the ways to its cause and to the alerts
     * it caused: every alert as the person who asked may see it, so an
     * alert, or a cause, they may not see is not found.
     */
    this.post(
      DATA_OBSERVABILITY_API_ROUTES.alertLineage(":id"),
      READ_PERMISSIONS,
      async (
        projectId: ObjectID,
        req: ExpressRequest,
        props: DatabaseCommonInteractionProps,
      ) => {
        const answer: DataAlertLineageAnswer | null =
          await DataAlertLineageReader.read({
            projectId,
            alertId: DataObservabilityAPI.readId(req),
            now: OneUptimeDate.getCurrentDate(),
            reader: props,
          });

        if (!answer) {
          throw new BadDataException("Alert not found.");
        }

        return answer as unknown as JSONObject;
      },
      { allowsApiKey: true },
    );

    this.post(
      DATA_OBSERVABILITY_API_ROUTES.tableSensitivity,
      READ_PERMISSIONS,
      async (
        projectId: ObjectID,
        req: ExpressRequest,
        props: DatabaseCommonInteractionProps,
      ) => {
        const body: JSONObject = (req.body || {}) as JSONObject;
        const dataAssetId: string =
          typeof body["dataAssetId"] === "string" ? body["dataAssetId"] : "";

        if (!ObjectID.isValidUUID(dataAssetId)) {
          throw new BadDataException("Name the table by its ID.");
        }

        await DataObservabilityAPI.assertCanReadTable(
          projectId,
          new ObjectID(dataAssetId),
          props,
        );

        return {
          columns: await DataTableSensitivity.read({
            projectId,
            dataAssetId: new ObjectID(dataAssetId),
          }),
        } as unknown as JSONObject;
      },
    );

    this.post(
      DATA_OBSERVABILITY_API_ROUTES.reconciliationSync(":id"),
      OPERATE_PERMISSIONS,
      async (
        projectId: ObjectID,
        req: ExpressRequest,
        props: DatabaseCommonInteractionProps,
      ) => {
        return (await DataReconciliationSync.sync({
          projectId,
          reconciliationId: DataObservabilityAPI.readId(req),
          props,
        })) as unknown as JSONObject;
      },
      { allowsApiKey: false, connectsToStore: true },
    );

    this.post(
      DATA_OBSERVABILITY_API_ROUTES.reconciliationRunNow(":id"),
      OPERATE_PERMISSIONS,
      async (projectId: ObjectID, req: ExpressRequest) => {
        const reconciliation: DataReconciliation | null =
          await DataReconciliationService.findOneBy({
            query: { _id: DataObservabilityAPI.readId(req), projectId },
            select: {
              _id: true,
              sourceDataCheckId: true,
              targetDataCheckId: true,
            },
            props: { isRoot: true },
          });

        if (!reconciliation?.id) {
          throw new BadDataException("Reconciliation not found.");
        }

        const checkIds: Array<ObjectID> = [
          reconciliation.sourceDataCheckId,
          reconciliation.targetDataCheckId,
        ].filter((id: ObjectID | undefined): id is ObjectID => {
          return Boolean(id);
        });

        if (checkIds.length < 2) {
          throw new BadDataException(
            "This reconciliation's checks are not set up yet: save it again to make them.",
          );
        }

        const now: Date = OneUptimeDate.getCurrentDate();
        const checks: Array<DataCheck> = await DataCheckService.findBy({
          query: { _id: QueryHelper.any(checkIds), projectId },
          select: { _id: true, dataStoreId: true },
          limit: checkIds.length,
          skip: 0,
          props: { isRoot: true },
        });

        for (const check of checks) {
          await DataCheckService.updateColumnsByIdWithoutHooks({
            id: check.id!,
            data: { nextRunAt: now } as never,
          });
        }

        // Each side's store collects right away, unless a probe or Database Agent does on its next poll.
        for (const dataStoreId of new Set(
          checks.map((check: DataCheck): string => {
            return check.dataStoreId!.toString();
          }),
        )) {
          const store: DataStore | null = await DataStoreService.findOneBy({
            query: { _id: new ObjectID(dataStoreId), projectId },
            select: {
              _id: true,
              scanProbeId: true,
              tableHealthDatabaseServerId: true,
            },
            props: { isRoot: true },
          });

          if (store?.id) {
            await DataStoreService.updateColumnsByIdWithoutHooks({
              id: store.id,
              data: { nextTableHealthCollectionAt: now } as never,
            });

            if (
              getDataObservabilityCollector(store) ===
              DataObservabilityCollector.OneUptime
            ) {
              await queueTableHealthCollection({
                projectId,
                dataStoreId: store.id,
              });
            }
          }
        }

        return {};
      },
      { allowsApiKey: false, connectsToStore: true },
    );

    this.post(
      DATA_OBSERVABILITY_API_ROUTES.dataProductBadgeReset(":id"),
      OPERATE_PERMISSIONS,
      async (
        projectId: ObjectID,
        req: ExpressRequest,
        props: DatabaseCommonInteractionProps,
      ) => {
        const product: DataProduct | null = await DataProductService.findOneBy({
          query: { _id: DataObservabilityAPI.readId(req), projectId },
          select: { _id: true, projectId: true, name: true, badgeToken: true },
          props: { isRoot: true },
        });

        if (!product?.id) {
          throw new BadDataException("Data product not found.");
        }

        const badgeToken: string = ObjectID.generate().toString();

        await DataProductService.updateColumnsByIdWithoutHooks({
          id: product.id,
          data: { badgeToken } as never,
        });

        /*
         * Who reset the badge's link, and when: the old link stops showing
         * the badge. The token is OneUptime's to write and a secret, so the
         * entry says it changed, never what it is.
         */
        await AuditLogService.recordUpdate({
          model: new DataProduct(),
          before: product,
          updatedFields: { badgeToken },
          itemId: product.id,
          props,
          includeColumns: ["badgeToken"],
        });

        return { badgeToken };
      },
    );

    /*
     * The badge needs no sign-in - it is embedded where nobody has one - so
     * its secret is the token in its URL. An unknown product and a wrong
     * token answer alike. It is only ever loaded through <img>, and the
     * headers keep it inert when opened as a page.
     */
    this.router.get(
      DATA_OBSERVABILITY_API_ROUTES.dataProductBadge(":id"),
      async (req: ExpressRequest, res: ExpressResponse) => {
        try {
          const id: string = String(req.params["id"] || "");
          const token: string =
            typeof req.query["token"] === "string" ? req.query["token"] : "";
          const product: DataProduct | null =
            ObjectID.isValidUUID(id) && token
              ? await DataProductService.findOneBy({
                  query: { _id: new ObjectID(id) },
                  select: { badgeToken: true, status: true, dataAsOf: true },
                  props: { isRoot: true },
                })
              : null;

          if (
            !product?.badgeToken ||
            !DataObservabilityAPI.isSameSecret(product.badgeToken, token)
          ) {
            res.status(404).send("Not Found");
            return;
          }

          res.setHeader("Content-Type", "image/svg+xml");
          res.setHeader("Cache-Control", "no-cache, no-store, must-revalidate");
          res.setHeader("X-Content-Type-Options", "nosniff");
          res.setHeader(
            "Content-Security-Policy",
            "sandbox; script-src 'none'; object-src 'none'",
          );
          res.send(
            renderDataProductBadge({
              status:
                (product.status as DataProductStatus) ||
                DataProductStatus.Unknown,
              dataAsOf: product.dataAsOf ? new Date(product.dataAsOf) : null,
            }),
          );
        } catch (error) {
          logger.error(error);
          res.status(500).send("Internal Server Error");
        }
      },
    );

    this.post(
      DATA_OBSERVABILITY_API_ROUTES.checkRunNow(":id"),
      OPERATE_PERMISSIONS,
      async (
        projectId: ObjectID,
        req: ExpressRequest,
        props: DatabaseCommonInteractionProps,
      ) => {
        const checkId: ObjectID = DataObservabilityAPI.readId(req);

        await DataObservabilityAPI.assertCanChangeCheck(
          projectId,
          checkId,
          props,
        );

        const check: DataCheck | null = await DataCheckService.findOneBy({
          query: { _id: checkId, projectId },
          select: { _id: true, dataStoreId: true },
          props: { isRoot: true },
        });

        if (!check?.id || !check.dataStoreId) {
          throw new BadDataException("Data check not found.");
        }

        const now: Date = OneUptimeDate.getCurrentDate();

        await DataCheckService.updateColumnsByIdWithoutHooks({
          id: check.id,
          data: { nextRunAt: now } as never,
        });

        const store: DataStore | null = await DataStoreService.findOneBy({
          query: { _id: check.dataStoreId, projectId },
          select: {
            _id: true,
            scanProbeId: true,
            tableHealthDatabaseServerId: true,
          },
          props: { isRoot: true },
        });

        if (store?.id) {
          await DataStoreService.updateColumnsByIdWithoutHooks({
            id: store.id,
            data: { nextTableHealthCollectionAt: now } as never,
          });

          // A probe's or Database Agent's store is collected at its next poll.
          if (
            getDataObservabilityCollector(store) ===
            DataObservabilityCollector.OneUptime
          ) {
            await queueTableHealthCollection({
              projectId,
              dataStoreId: store.id,
            });
          }
        }

        return {};
      },
      { allowsApiKey: false, connectsToStore: true },
    );

    this.post(
      DATA_OBSERVABILITY_API_ROUTES.tableErrors,
      READ_PERMISSIONS,
      async (
        projectId: ObjectID,
        req: ExpressRequest,
        props: DatabaseCommonInteractionProps,
      ) => {
        const body: JSONObject = (req.body || {}) as JSONObject;
        const dataAssetId: string =
          typeof body["dataAssetId"] === "string" ? body["dataAssetId"] : "";

        if (!ObjectID.isValidUUID(dataAssetId)) {
          throw new BadDataException("Name the table by its ID.");
        }

        await DataObservabilityAPI.assertCanReadTable(
          projectId,
          new ObjectID(dataAssetId),
          props,
        );

        return (await DataTableErrors.read({
          projectId,
          dataAssetId: new ObjectID(dataAssetId),
          now: OneUptimeDate.getCurrentDate(),
        })) as unknown as JSONObject;
      },
    );

    this.post(
      DATA_OBSERVABILITY_API_ROUTES.aiAppTables,
      READ_PERMISSIONS,
      async (
        projectId: ObjectID,
        _req: ExpressRequest,
        props: DatabaseCommonInteractionProps,
      ) => {
        const tables: Array<DataObservabilityAiAppTable> =
          await DataAiAppTables.readLate(
            projectId,
            OneUptimeDate.getCurrentDate(),
          );
        const scope: DataObservabilityScope =
          await DataObservabilityReadScope.get(projectId, props);
        // The late tables the person who asked may read (#6553).
        const readableIds: Set<string> | null = scope.isWholeProject
          ? null
          : await DataObservabilityReadScope.getReadableIds({
              service: DataAssetService,
              query: scope.assetQuery,
              ids: Array.from(
                new Set(
                  tables.map((table: DataObservabilityAiAppTable): string => {
                    return table.dataAssetId;
                  }),
                ),
              ),
            });

        return {
          tables: tables.filter(
            (table: DataObservabilityAiAppTable): boolean => {
              return !readableIds || readableIds.has(table.dataAssetId);
            },
          ),
        } as unknown as JSONObject;
      },
    );

    this.post(
      DATA_OBSERVABILITY_API_ROUTES.databaseServerStores,
      READ_PERMISSIONS,
      async (
        projectId: ObjectID,
        req: ExpressRequest,
        props: DatabaseCommonInteractionProps,
      ) => {
        const body: JSONObject = (req.body || {}) as JSONObject;
        const databaseServerId: string =
          typeof body["databaseServerId"] === "string"
            ? body["databaseServerId"]
            : "";

        if (!ObjectID.isValidUUID(databaseServerId)) {
          throw new BadDataException("Name the database server by its ID.");
        }

        const linked: Array<DataStore> = await DataStoreService.findBy({
          query: {
            projectId,
            databaseServerId: new ObjectID(databaseServerId),
            isArchived: false,
          },
          select: { _id: true },
          skip: 0,
          limit: MAX_STORES,
          props: { isRoot: true },
        });
        const ids: Set<string> = new Set(
          linked.map((store: DataStore): string => {
            return store.id?.toString() || "";
          }),
        );

        return {
          stores: (
            await DataObservabilityAPI.getStoreSummaries(
              projectId,
              OneUptimeDate.getCurrentDate(),
              await DataObservabilityReadScope.get(projectId, props),
            )
          ).filter((store: DataObservabilityStoreSummary) => {
            return ids.has(store.dataStoreId);
          }),
        } as unknown as JSONObject;
      },
    );

    this.post(
      DATA_OBSERVABILITY_API_ROUTES.storagePaths,
      READ_PERMISSIONS,
      async (projectId: ObjectID) => {
        const stores: Array<DataStore> = await DataStoreService.findBy({
          query: {
            projectId,
            isArchived: false,
            kind: new Includes([...OBJECT_STORE_KINDS]),
          },
          select: {
            _id: true,
            name: true,
            kind: true,
            watchedPaths: true,
            tableHealthStatus: true,
            tableHealthMessage: true,
            tableHealthCollectedAt: true,
          },
          sort: { name: SortOrder.Ascending },
          skip: 0,
          limit: MAX_STORES,
          props: { isRoot: true },
        });

        return {
          stores: stores.map(
            (store: DataStore): DataObservabilityStoragePathStore => {
              return {
                dataStoreId: store.id!.toString(),
                name: store.name || "",
                kind: store.kind || "",
                watchedPaths: store.watchedPaths || "",
                status: store.tableHealthStatus || null,
                message: store.tableHealthMessage || null,
                collectedAt: store.tableHealthCollectedAt
                  ? OneUptimeDate.fromString(
                      store.tableHealthCollectedAt,
                    ).toISOString()
                  : null,
              };
            },
          ),
        } as unknown as JSONObject;
      },
    );

    this.post(
      DATA_OBSERVABILITY_API_ROUTES.storagePathsSave(":id"),
      CONNECT_PERMISSIONS,
      async (
        projectId: ObjectID,
        req: ExpressRequest,
        props: DatabaseCommonInteractionProps,
      ) => {
        const dataStoreId: ObjectID = DataObservabilityAPI.readId(req);
        const store: DataStore | null = await DataStoreService.findOneBy({
          query: {
            _id: dataStoreId,
            projectId,
            isArchived: false,
            kind: new Includes([...OBJECT_STORE_KINDS]),
          },
          select: {
            _id: true,
            projectId: true,
            name: true,
            kind: true,
            watchedPaths: true,
            isTableHealthEnabled: true,
          },
          props: { isRoot: true },
        });

        if (!store?.id) {
          throw new BadDataException("Bucket not found.");
        }

        const watchedPaths: string | null = normalizeWatchedPaths(
          ((req.body || {}) as JSONObject)["watchedPaths"],
        );

        await DataStoreService.updateColumnsByIdWithoutHooks({
          id: store.id,
          data: {
            watchedPaths,
            ...(watchedPaths
              ? {
                  isTableHealthEnabled: true,
                  nextTableHealthCollectionAt: null,
                }
              : {}),
          } as never,
        });

        // Written round the hooks, so recorded here: who set which paths to watch.
        await AuditLogService.recordUpdate({
          model: new DataStore(),
          before: store,
          updatedFields: {
            watchedPaths,
            ...(watchedPaths ? { isTableHealthEnabled: true } : {}),
          },
          itemId: store.id,
          props,
        });

        /*
         * A bucket counts for Data Observability only once paths of it are
         * watched (#7325): the products menu stops, or starts, saying "Not
         * set up" at once, as it does when a store is added or deleted.
         */
        await ProjectUsageCache.forgetProjects([projectId]);

        /*
         * With no paths left, nothing collects this bucket again: its tables are
         * called dropped now, as they would be at a collection, not left to go late.
         */
        if (!watchedPaths) {
          await TableHealthIngest.recordSnapshot({
            store: {
              id: store.id,
              projectId,
              name: store.name || "",
              kind: store.kind || "",
            },
            snapshot: {
              engine: "storage",
              collectedAt: OneUptimeDate.getCurrentDate().toISOString(),
              tables: [],
              isComplete: true,
              warnings: [],
            },
          });
        }

        return { watchedPaths } as unknown as JSONObject;
      },
      { allowsApiKey: false, connectsToStore: true },
    );

    this.post(
      DATA_OBSERVABILITY_API_ROUTES.sourceSuggestions,
      READ_PERMISSIONS,
      async (projectId: ObjectID) => {
        return {
          suggestions: await DataSourceSuggestions.read(projectId),
        } as unknown as JSONObject;
      },
    );

    this.post(
      DATA_OBSERVABILITY_API_ROUTES.connectStore,
      CONNECT_PERMISSIONS,
      async (projectId: ObjectID, req: ExpressRequest) => {
        return (await DataObservabilityAPI.connectStore(
          projectId,
          (req.body || {}) as JSONObject,
        )) as unknown as JSONObject;
      },
      { allowsApiKey: false, connectsToStore: true },
    );

    /*
     * A database's settings (#11147): how it is reached, what else uses it,
     * and what the caller may change - read by anyone who may read Data
     * Observability, never with a connection string.
     */
    this.post(
      DATA_OBSERVABILITY_API_ROUTES.storeSettings(":id"),
      READ_PERMISSIONS,
      async (
        projectId: ObjectID,
        req: ExpressRequest,
        props: DatabaseCommonInteractionProps,
      ) => {
        return (await DataObservabilityStoreSettings.read({
          projectId,
          dataStoreId: DataObservabilityAPI.readStoreId(req),
          props,
        })) as unknown as JSONObject;
      },
    );

    // Renamed, or reached another way: by those who may connect a database.
    this.post(
      DATA_OBSERVABILITY_API_ROUTES.storeUpdate(":id"),
      CONNECT_PERMISSIONS,
      async (
        projectId: ObjectID,
        req: ExpressRequest,
        props: DatabaseCommonInteractionProps,
      ) => {
        await DataObservabilityStoreSettings.update({
          projectId,
          dataStoreId: DataObservabilityAPI.readStoreId(req),
          body: (req.body || {}) as JSONObject,
          props,
        });

        return {};
      },
      { allowsApiKey: false, connectsToStore: true },
    );

    // Data Observability forgets it; Data Security keeps it.
    this.post(
      DATA_OBSERVABILITY_API_ROUTES.storeRemove(":id"),
      CONNECT_PERMISSIONS,
      async (
        projectId: ObjectID,
        req: ExpressRequest,
        props: DatabaseCommonInteractionProps,
      ) => {
        await DataObservabilityStoreSettings.remove({
          projectId,
          dataStoreId: DataObservabilityAPI.readStoreId(req),
          props,
        });

        return {};
      },
    );

    // Deleted from OneUptime: through Data Security's own delete while it relies on it.
    this.post(
      DATA_OBSERVABILITY_API_ROUTES.storeDelete(":id"),
      CONNECT_PERMISSIONS,
      async (
        projectId: ObjectID,
        req: ExpressRequest,
        props: DatabaseCommonInteractionProps,
      ) => {
        await DataObservabilityStoreSettings.delete({
          projectId,
          dataStoreId: DataObservabilityAPI.readStoreId(req),
          props,
        });

        return {};
      },
    );

    // The Database Agents a database can be read through (#11148), for those who choose one.
    this.post(
      DATA_OBSERVABILITY_API_ROUTES.databaseAgents,
      READ_PERMISSIONS,
      async (projectId: ObjectID) => {
        return {
          agents: (await DataObservabilityDatabaseAgents.list(
            projectId,
          )) as unknown as Array<JSONObject>,
        };
      },
    );
  }

  /*
   * The databases Data Observability reads, with how their last collection
   * went. For a caller whose reads are narrowed (#6553), the ones holding a
   * table they may read. No table is read for them (#12739): each
   * database's late tables are the late tables being read for the same
   * request when they are passed in, and counted by the index on lateAt
   * when not; the databases holding a table a narrowed caller may read are
   * one grouped read.
   */
  public static async getStoreSummaries(
    projectId: ObjectID,
    now: Date,
    scope: DataObservabilityScope = DataObservabilityReadScope.wholeProject(
      projectId,
    ),
    lateTables?: Promise<Array<DataObservabilityOverviewAsset>> | undefined,
  ): Promise<Array<DataObservabilityStoreSummary>> {
    const select: Select<DataStore> = {
      _id: true,
      name: true,
      kind: true,
      isTableHealthEnabled: true,
      scanProbeId: true,
      scanProbe: { name: true },
      tableHealthStatus: true,
      tableHealthMessage: true,
      tableHealthCollectedAt: true,
      tableHealthAttemptedAt: true,
      tableHealthAssetCount: true,
      tableHealthSkippedTables: true,
      connectionString: true,
      cloudConnectionId: true,
      watchedPaths: true,
      tableHealthDatabaseServerId: true,
      tableHealthDatabaseName: true,
      tableHealthRemovedAt: true,
    };
    // Read side by side: none waits on another.
    const [databases, buckets, alertsByStore, lateByStore, readableStores]: [
      Array<DataStore>,
      Array<DataStore>,
      Map<string, number>,
      Map<string, number>,
      Set<string> | null,
    ] = await Promise.all([
      DataStoreService.findBy({
        query: {
          projectId,
          isArchived: false,
          kind: new Includes([...COLLECTABLE_KINDS]),
          // Removed from Data Observability (#11147): Data Security's alone now.
          tableHealthRemovedAt: QueryHelper.isNull(),
        },
        select,
        sort: { name: SortOrder.Ascending },
        skip: 0,
        limit: MAX_STORES,
        props: { isRoot: true },
      }),
      // Buckets count once someone named paths of them, and a project can have thousands that don't.
      DataStoreService.findBy({
        query: {
          projectId,
          isArchived: false,
          kind: new Includes([...OBJECT_STORE_KINDS]),
          watchedPaths: QueryHelper.notNull(),
          tableHealthRemovedAt: QueryHelper.isNull(),
        },
        select,
        sort: { name: SortOrder.Ascending },
        skip: 0,
        limit: MAX_STORES,
        props: { isRoot: true },
      }),
      DataObservabilityAttentionReader.getAlertMonitorCountByStore(projectId),
      lateTables
        ? lateTables.then(countLateTablesOfEachStore)
        : DataObservabilityAttentionReader.countLateTablesByStore({
            scope,
            now,
          }),
      // The databases a narrowed caller sees: the ones holding a table they may read.
      scope.isWholeProject
        ? Promise.resolve(null)
        : this.getStoresHoldingReadableTables(scope),
    ]);
    const stores: Array<DataStore> = [...databases, ...buckets];

    // The Database Agents some are read through (#11148): whether each can read now.
    const agents: Map<string, DatabaseAgentOfServer> =
      await DataObservabilityDatabaseAgents.readByServer({
        projectId,
        serverIds: stores
          .map((store: DataStore): ObjectID | undefined => {
            return store.tableHealthDatabaseServerId;
          })
          .filter((id: ObjectID | undefined): id is ObjectID => {
            return Boolean(id);
          }),
      });

    /*
     * A store with no way in is watched by nobody: it is one of the suggestions
     * (DataSourceSuggestions), not a database waiting for its first collection.
     */
    return stores
      .filter((store: DataStore) => {
        return (
          Boolean(store.id) &&
          isStoreConnected(store) &&
          (!readableStores ||
            readableStores.has(store.id!.toString().toLowerCase()))
        );
      })
      .map((store: DataStore): DataObservabilityStoreSummary => {
        const collector: DataObservabilityCollector =
          getDataObservabilityCollector(store);
        const agent: DatabaseAgentOfServer | undefined =
          store.tableHealthDatabaseServerId
            ? agents.get(
                store.tableHealthDatabaseServerId.toString().toLowerCase(),
              )
            : undefined;

        return {
          dataStoreId: store.id!.toString(),
          name: store.name || "",
          kind: store.kind || "",
          isTableHealthEnabled: store.isTableHealthEnabled !== false,
          collector,
          probeName: store.scanProbe?.name || null,
          ...(collector === DataObservabilityCollector.DatabaseAgent
            ? {
                databaseServerName: agent?.server.name || null,
                agentState: getDatabaseAgentStateForStore({
                  agentOfServer: agent,
                  kind: store.kind,
                  databaseName: store.tableHealthDatabaseName,
                }),
              }
            : {}),
          status: store.tableHealthStatus || null,
          message: store.tableHealthMessage || null,
          collectedAt: store.tableHealthCollectedAt
            ? OneUptimeDate.fromString(
                store.tableHealthCollectedAt,
              ).toISOString()
            : null,
          attemptedAt: store.tableHealthAttemptedAt
            ? OneUptimeDate.fromString(
                store.tableHealthAttemptedAt,
              ).toISOString()
            : null,
          assetCount: store.tableHealthAssetCount || 0,
          lateAssetCount:
            lateByStore.get(store.id!.toString().toLowerCase()) || 0,
          alertMonitorCount: alertsByStore.get(store.id!.toString()) || 0,
          skippedTables: (
            readSkippedTables(store.tableHealthSkippedTables, now)?.tables || []
          ).map((table: SkippedTable): DataObservabilitySkippedTable => {
            return {
              table: table.table,
              read: table.read,
              reason: table.reason,
              nextTryAt: table.nextTryAt,
            };
          }),
        };
      });
  }

  // How each of some checks stands now, for a list of them: the Checks page's Status.
  public static async getCheckHealth(
    projectId: ObjectID,
    body: JSONObject,
    reader: DatabaseCommonInteractionProps,
  ): Promise<DataObservabilityCheckHealthResponse> {
    const given: unknown = body["dataCheckIds"];

    if (!Array.isArray(given)) {
      throw new BadDataException("Name the checks: dataCheckIds.");
    }

    const ids: Array<string> = Array.from(
      new Set(
        given.filter((id: unknown): id is string => {
          return typeof id === "string" && ObjectID.isValidUUID(id);
        }),
      ),
    );

    if (ids.length > MAX_CHECK_HEALTH_IDS) {
      throw new BadDataException(
        `Ask for at most ${MAX_CHECK_HEALTH_IDS} checks at a time.`,
      );
    }

    if (ids.length === 0) {
      return { checks: {} };
    }

    // A check the reader may not read is left out, as a check of another project is (#6553).
    const scope: DataObservabilityScope = await DataObservabilityReadScope.get(
      projectId,
      reader,
    );
    const checks: Array<DataCheck> = await DataCheckService.findBy({
      query: withConditions<DataCheck>(scope.checkQuery, {
        _id: QueryHelper.any(ids),
      }),
      select: {
        _id: true,
        checkType: true,
        isEnabled: true,
        lastRunAt: true,
        lastRunStatus: true,
        monitorId: true,
      },
      skip: 0,
      limit: ids.length,
      props: { isRoot: true },
    });
    const answers: Map<string, DataCheckHealthAnswer> =
      await DataObservabilityAttentionReader.getCheckHealth({
        projectId,
        reader,
        checks,
      });
    const response: DataObservabilityCheckHealthResponse = { checks: {} };

    for (const [id, answer] of answers) {
      response.checks[id] = answer;
    }

    return response;
  }

  /*
   * What needs someone now, for whoever asked, with what it is worked out
   * from: the Overview's Needs Attention, the Issues page and Home's, read
   * the same way. The late tables are read by the index on lateAt, and
   * never every table the reader may read (#12739): the read costs what
   * the late tables, the checks and the pipelines cost, however many tables
   * the project watches.
   */
  public static async readAttentionState(data: {
    projectId: ObjectID;
    now: Date;
    reader: DatabaseCommonInteractionProps;
    // The reader's scope, when the caller has it already.
    scope?: DataObservabilityScope | undefined;
  }): Promise<DataObservabilityAttentionState> {
    const scope: DataObservabilityScope =
      data.scope ||
      (await DataObservabilityReadScope.get(data.projectId, data.reader));
    /*
     * Everything is read at once: the late tables; the databases, which
     * count them once read; and the checks, pipelines and the rest, which
     * wait for neither.
     */
    const lateTablesRead: Promise<Array<DataObservabilityOverviewAsset>> =
      DataObservabilityAttentionReader.readLateTables({ scope, now: data.now });
    const storesRead: Promise<Array<DataObservabilityStoreSummary>> =
      this.getStoreSummaries(data.projectId, data.now, scope, lateTablesRead);
    const [lateAssets, stores, attention]: [
      Array<DataObservabilityOverviewAsset>,
      Array<DataObservabilityStoreSummary>,
      DataObservabilityAttention,
    ] = await Promise.all([
      lateTablesRead,
      storesRead,
      DataObservabilityAttentionReader.read({
        projectId: data.projectId,
        now: data.now,
        reader: data.reader,
        stores: storesRead,
        lateAssets: lateTablesRead,
        scope,
      }),
    ]);

    return { scope, stores, lateAssets, attention };
  }

  // A page of what needs someone, worst first, filtered: the Issues page.
  public static async getIssues(
    projectId: ObjectID,
    body: JSONObject,
    reader: DatabaseCommonInteractionProps,
  ): Promise<DataObservabilityIssuesResponse> {
    // A filter it cannot read is refused before anything is read.
    const request: DataObservabilityIssuesRequest =
      DataObservabilityIssues.readRequest(body);
    const state: DataObservabilityAttentionState =
      await this.readAttentionState({
        projectId,
        now: OneUptimeDate.getCurrentDate(),
        reader,
      });

    return await DataObservabilityIssues.answer({
      request,
      items: state.attention.items,
      storeIdByCheckId: state.attention.storeIdByCheckId,
      stores: state.stores,
      reader,
    });
  }

  public static async getOverview(
    projectId: ObjectID,
    // Whoever asked: the alerts named are the ones they may see. Read as nobody, none private.
    reader: DatabaseCommonInteractionProps = {},
  ): Promise<DataObservabilityOverview> {
    const now: Date = OneUptimeDate.getCurrentDate();
    const scope: DataObservabilityScope = await DataObservabilityReadScope.get(
      projectId,
      reader,
    );
    /*
     * Read side by side: what needs someone; its figures - tables, dropped,
     * unused - counted, never read table by table (#12987); the schema
     * changes of the tables the reader may read; and the owners.
     */
    const [state, tables, schemaChanges, owners]: [
      DataObservabilityAttentionState,
      DataObservabilityTableCounts,
      {
        schemaChangeCount: number;
        recentChanges: Array<DataObservabilityOverviewChange>;
      },
      { tableOwnerCount: number; ownerRuleCount: number },
    ] = await Promise.all([
      this.readAttentionState({ projectId, now, reader, scope }),
      this.countTables({ scope, now }),
      this.readSchemaChanges({ projectId, scope, now }),
      DataObservabilityAttentionReader.getOwnerCounts(projectId),
    ]);
    const { stores, lateAssets, attention } = state;
    const {
      assetCount,
      droppedAssetCount,
      unusedAssetCount,
      unusedSizeInBytes,
    } = tables;
    const { schemaChangeCount, recentChanges } = schemaChanges;

    // A database nobody watches needs no alerts: the ones watched do.
    const watchedStores: Array<DataObservabilityStoreSummary> = stores.filter(
      (store: DataObservabilityStoreSummary) => {
        return store.isTableHealthEnabled;
      },
    );
    const storesWithoutAlerts: Array<DataObservabilityStoreSummary> =
      watchedStores.filter((store: DataObservabilityStoreSummary) => {
        return store.alertMonitorCount === 0;
      });

    return {
      storeCount: stores.length,
      assetCount,
      lateAssetCount: lateAssets.length,
      droppedAssetCount,
      unusedAssetCount,
      unusedSizeInBytes,
      schemaChangeCount,
      failingStoreCount: stores.filter(
        (store: DataObservabilityStoreSummary) => {
          return store.isTableHealthEnabled && store.status === "Failed";
        },
      ).length,
      lateAssets: lateAssets.slice(0, OVERVIEW_LIST_LENGTH),
      recentChanges,
      stores,
      attention: attention.items.slice(0, MAX_DATA_ATTENTION_ITEMS),
      attentionCount: attention.items.length,
      failingCheckCount: attention.failingCheckCount,
      setup: {
        storeCount: watchedStores.length,
        storesWithAlertsCount:
          watchedStores.length - storesWithoutAlerts.length,
        firstStoreWithoutAlertsId: storesWithoutAlerts[0]?.dataStoreId || null,
        checkCount: attention.checkCount,
        pipelineCount: attention.pipelineCount,
        tableOwnerCount: owners.tableOwnerCount,
        ownerRuleCount: owners.ownerRuleCount,
      },
    };
  }

  // A route about one table answers only for a table its caller may read (#6553).
  public static async assertCanReadTable(
    projectId: ObjectID,
    dataAssetId: ObjectID,
    props: DatabaseCommonInteractionProps,
  ): Promise<void> {
    if (
      !(await DataObservabilityReadScope.canReadTable({
        projectId,
        dataAssetId,
        props,
      }))
    ) {
      throw new BadDataException("Table not found.");
    }
  }

  // An action on one check is taken only on a check its caller may change (#6553).
  public static async assertCanChangeCheck(
    projectId: ObjectID,
    dataCheckId: ObjectID,
    props: DatabaseCommonInteractionProps,
  ): Promise<void> {
    if (
      !(await DataObservabilityReadScope.canChangeCheck({
        projectId,
        dataCheckId,
        props,
      }))
    ) {
      throw new BadDataException("Data check not found.");
    }
  }

  public static async connectStore(
    projectId: ObjectID,
    body: JSONObject,
  ): Promise<DataObservabilityConnectStoreResponse> {
    const name: string =
      typeof body["name"] === "string" ? body["name"].trim() : "";
    const kind: unknown = body["kind"];
    const info: DataStoreKindInfo | undefined =
      typeof kind === "string" ? getDataStoreKindInfo(kind) : undefined;

    if (!name) {
      throw new BadDataException("Give the database a name.");
    }

    if (!info || !COLLECTABLE_KINDS.includes(info.kind)) {
      throw new BadDataException(
        `Choose one of: ${COLLECTABLE_KINDS.join(", ")}.`,
      );
    }

    const connectionString: string =
      typeof body["connectionString"] === "string"
        ? body["connectionString"].trim()
        : "";
    const probeIdValue: unknown = body["probeId"];
    const probeConnectionVariable: unknown = body["probeConnectionVariable"];
    const databaseServerIdValue: unknown = body["databaseServerId"];
    let probe: Probe | null = null;
    let agent: { server: DatabaseServer; databaseName: string | null } | null =
      null;

    if (typeof databaseServerIdValue === "string" && databaseServerIdValue) {
      // A Database Agent that already reaches the database (#11148): no login leaves it.
      agent = await DataObservabilityStoreSettings.readAgentChoice({
        projectId,
        kind: info.kind,
        databaseServerId: databaseServerIdValue,
        databaseName: body["databaseName"],
      });
    } else if (typeof probeIdValue === "string" && probeIdValue) {
      if (!ObjectID.isValidUUID(probeIdValue)) {
        throw new BadDataException("Probe not found.");
      }

      probe = await ProbeService.findOneBy({
        query: { _id: new ObjectID(probeIdValue), projectId },
        select: { _id: true, isGlobalProbe: true },
        props: { isRoot: true },
      });

      if (!probe?.id || probe.isGlobalProbe) {
        throw new BadDataException(
          "Choose one of this project's own probes: a global probe never reads a customer's database.",
        );
      }

      if (!isValidProbeConnectionVariable(probeConnectionVariable)) {
        throw new BadDataException(
          "Name the probe's environment variable that holds the connection string: upper-case letters, digits and underscores, not one of the probe's own settings.",
        );
      }
    }

    const existingStoreId: unknown = body["dataStoreId"];
    const isKnownStore: boolean =
      typeof existingStoreId === "string" && existingStoreId.length > 0;

    // A store the project knows of may keep the connection string Data Security keeps for it.
    if (!agent && !probe && !connectionString && !isKnownStore) {
      throw new BadDataException(NO_WAY_IN_MESSAGE);
    }

    // A store the project already knows of takes the connection, rather than a second row.
    if (isKnownStore) {
      return await DataObservabilityAPI.connectKnownStore({
        projectId,
        dataStoreId: existingStoreId as string,
        connectionString,
        probe,
        probeConnectionVariable: probeConnectionVariable as string | undefined,
        agent,
      });
    }

    const now: Date = OneUptimeDate.getCurrentDate();
    const store: DataStore = new DataStore();

    store.projectId = projectId;
    store.name = name;
    store.kind = info.kind;
    store.provider = info.provider;
    store.family = info.family;
    // Data Security lists it as connected from here: Data Observability's to delete while Data Security holds nothing of it.
    store.discoveredFrom = DATA_OBSERVABILITY_FOUND_FROM;
    store.storeKey = `manual:${ObjectID.generate().toString()}`;
    store.firstSeenAt = now;
    store.lastSeenAt = now;
    store.isTableHealthEnabled = true;
    store.nextTableHealthCollectionAt = now;
    // Data Observability reads the catalog; content scans are Data Security's to turn on.
    store.isContentScanEnabled = false;

    if (agent) {
      store.tableHealthDatabaseServerId = agent.server.id!;
      if (agent.databaseName !== null) {
        store.tableHealthDatabaseName = agent.databaseName;
      }
    } else if (probe?.id) {
      store.scanProbeId = probe.id;
      store.probeConnectionVariable = probeConnectionVariable as string;
    } else {
      store.connectionString = connectionString;
    }

    const created: DataStore = await DataStoreService.create({
      data: store,
      props: { isRoot: true },
    });

    // OneUptime's workers read it now; a probe or a Database Agent at its next poll.
    if (!probe?.id && !agent) {
      await queueTableHealthCollection({
        projectId,
        dataStoreId: created.id!,
      });
    }

    return { dataStoreId: created.id!.toString() };
  }

  private static async connectKnownStore(data: {
    projectId: ObjectID;
    dataStoreId: string;
    connectionString: string;
    probe: Probe | null;
    probeConnectionVariable: string | undefined;
    agent: { server: DatabaseServer; databaseName: string | null } | null;
  }): Promise<DataObservabilityConnectStoreResponse> {
    if (!ObjectID.isValidUUID(data.dataStoreId)) {
      throw new BadDataException("Database not found.");
    }

    const known: DataStore | null = await DataStoreService.findOneBy({
      query: {
        _id: new ObjectID(data.dataStoreId),
        projectId: data.projectId,
        isArchived: false,
        kind: new Includes([...COLLECTABLE_KINDS]),
      },
      select: {
        _id: true,
        kind: true,
        connectionString: true,
        scanProbeId: true,
      },
      props: { isRoot: true },
    });

    if (!known?.id) {
      throw new BadDataException("Database not found.");
    }

    if (data.agent && !getDatabaseAgentEngineOfKind(known.kind)) {
      throw new BadDataException(
        "A Database Agent reads PostgreSQL and MySQL databases for Data Observability. Choose OneUptime or a probe for this one.",
      );
    }

    if (
      !data.agent &&
      !data.probe?.id &&
      !data.connectionString &&
      !known.connectionString
    ) {
      throw new BadDataException(NO_WAY_IN_MESSAGE);
    }

    /*
     * A store with no way in until now was never sampled by Data Security,
     * whatever its switch said. Connected from here, it stays so: the login
     * given here reads the catalog, and no value leaves the database until
     * Data Security turns its content scans on.
     */
    const hadNoWayIn: boolean = !known.connectionString && !known.scanProbeId;

    await DataStoreService.updateOneById({
      id: known.id,
      data: {
        isTableHealthEnabled: true,
        // Removed from Data Observability once (#11147): connected again, it is back.
        tableHealthRemovedAt: null,
        nextTableHealthCollectionAt: OneUptimeDate.getCurrentDate(),
        ...(hadNoWayIn && !data.agent ? { isContentScanEnabled: false } : {}),
        ...(data.agent
          ? {
              tableHealthDatabaseServerId: data.agent.server.id!,
              tableHealthDatabaseName: data.agent.databaseName,
            }
          : {
              tableHealthDatabaseServerId: null,
              tableHealthDatabaseName: null,
              ...(data.probe?.id
                ? {
                    scanProbeId: data.probe.id,
                    probeConnectionVariable: data.probeConnectionVariable,
                  }
                : data.connectionString
                  ? { connectionString: data.connectionString }
                  : {}),
            }),
      } as never,
      props: { isRoot: true },
    });

    if (!data.probe?.id && !data.agent) {
      await queueTableHealthCollection({
        projectId: data.projectId,
        dataStoreId: known.id,
      });
    }

    return { dataStoreId: known.id.toString() };
  }

  /*
   * The databases holding a table this scope may read, dropped tables
   * among them: one grouped read, by database, that hands back no table.
   */
  private static async getStoresHoldingReadableTables(
    scope: DataObservabilityScope,
  ): Promise<Set<string>> {
    const rows: Array<AggregateRow> = await DataAssetService.aggregateBy({
      query: scope.assetQuery,
      select: [{ expression: "COUNT(*)", alias: "tableCount" }],
      groupBy: [
        { expression: `"DataAsset"."dataStoreId"`, alias: "dataStoreId" },
      ],
      props: { isRoot: true },
    });
    const storeIds: Set<string> = new Set();

    for (const row of rows) {
      const storeId: string | null = AggregateResultUtil.toStringOrNull(
        row,
        "dataStoreId",
      );

      if (storeId) {
        storeIds.add(storeId.toLowerCase());
      }
    }

    return storeIds;
  }

  /*
   * THE OVERVIEW'S FIGURES OF THE TABLES ITS READER MAY READ (#12987): how
   * many there are, how many were dropped, and how many are unused and how
   * big those are (isDataAssetUnused) - counted in one grouped read with the
   * reader's scope, where every table was read to count them.
   */
  public static async countTables(data: {
    scope: DataObservabilityScope;
    now: Date;
  }): Promise<DataObservabilityTableCounts> {
    const isUnused: string = `"DataAsset"."isDropped" = false AND "DataAsset"."unreadSince" <= :unusedBefore`;
    const [row]: Array<AggregateRow> = await DataAssetService.aggregateBy({
      query: data.scope.assetQuery,
      select: [
        {
          expression: `COUNT(*) FILTER (WHERE "DataAsset"."isDropped" = false)`,
          alias: "assetCount",
        },
        {
          expression: `COUNT(*) FILTER (WHERE "DataAsset"."isDropped" = true)`,
          alias: "droppedAssetCount",
        },
        {
          expression: `COUNT(*) FILTER (WHERE ${isUnused})`,
          alias: "unusedAssetCount",
        },
        {
          expression: `COALESCE(SUM("DataAsset"."sizeInBytes") FILTER (WHERE ${isUnused}), 0)`,
          alias: "unusedSizeInBytes",
        },
      ],
      parameters: { unusedBefore: getUnusedCutoff(data.now) },
      props: { isRoot: true },
    });

    return {
      assetCount: AggregateResultUtil.toNumber(row, "assetCount"),
      droppedAssetCount: AggregateResultUtil.toNumber(row, "droppedAssetCount"),
      unusedAssetCount: AggregateResultUtil.toNumber(row, "unusedAssetCount"),
      unusedSizeInBytes: AggregateResultUtil.toNumber(row, "unusedSizeInBytes"),
    };
  }

  /*
   * The schema changes of the tables its reader may read: how many in the
   * last SCHEMA_CHANGE_WINDOW_IN_DAYS, and the latest few. A narrowed
   * caller's are those of the tables they may read (#6553), by those
   * tables' ids, read alone.
   */
  private static async readSchemaChanges(data: {
    projectId: ObjectID;
    scope: DataObservabilityScope;
    now: Date;
  }): Promise<{
    schemaChangeCount: number;
    recentChanges: Array<DataObservabilityOverviewChange>;
  }> {
    // A length of time, the same on every server (issue #8236).
    const since: Date = OneUptimeDate.addRemoveDurationInDays(
      data.now,
      -SCHEMA_CHANGE_WINDOW_IN_DAYS,
    );
    const feedScope: Query<DataAssetFeed> = data.scope.isWholeProject
      ? { projectId: data.projectId }
      : {
          projectId: data.projectId,
          dataAssetId: QueryHelper.any(
            await this.readTableIds(data.scope.assetQuery),
          ),
        };

    const [schemaChangeCount, recentFeed]: [number, Array<DataAssetFeed>] =
      await Promise.all([
        DataAssetFeedService.countBy({
          query: {
            ...feedScope,
            dataAssetFeedEventType: new Includes(SCHEMA_CHANGE_EVENTS),
            postedAt: QueryHelper.greaterThanEqualTo(since),
          },
          props: { isRoot: true },
        }).then((count: PositiveNumber): number => {
          return count.toNumber();
        }),
        DataAssetFeedService.findBy({
          query: {
            ...feedScope,
            dataAssetFeedEventType: new Includes(SCHEMA_CHANGE_EVENTS),
          },
          select: {
            _id: true,
            dataAssetId: true,
            dataAssetFeedEventType: true,
            feedInfoInMarkdown: true,
            postedAt: true,
            dataAsset: { assetKey: true, dataStoreName: true },
          },
          sort: { postedAt: SortOrder.Descending },
          skip: 0,
          limit: OVERVIEW_LIST_LENGTH,
          props: { isRoot: true },
        }),
      ]);

    return {
      schemaChangeCount,
      recentChanges: recentFeed
        .filter((item: DataAssetFeed) => {
          return Boolean(item.dataAssetId);
        })
        .map((item: DataAssetFeed): DataObservabilityOverviewChange => {
          return {
            dataAssetId: item.dataAssetId!.toString(),
            assetKey: item.dataAsset?.assetKey || "",
            dataStoreName: item.dataAsset?.dataStoreName || "",
            eventType: item.dataAssetFeedEventType || "",
            feedInfoInMarkdown: item.feedInfoInMarkdown || "",
            postedAt: item.postedAt
              ? OneUptimeDate.fromString(item.postedAt).toISOString()
              : null,
          };
        }),
    };
  }

  // The ids of the tables of the project its caller may read, dropped ones among them: no other column.
  private static async readTableIds(
    assetQuery: Query<DataAsset>,
  ): Promise<Array<string>> {
    const tables: Array<DataAsset> = await DataAssetService.findBy({
      query: assetQuery,
      select: { _id: true },
      skip: 0,
      limit: MAX_ASSETS_READ,
      props: { isRoot: true },
    });

    return tables
      .map((table: DataAsset): string => {
        return table.id?.toString() || "";
      })
      .filter(Boolean);
  }

  private post(
    route: string,
    permissions: Array<Permission>,
    handler: (
      projectId: ObjectID,
      req: ExpressRequest,
      props: DatabaseCommonInteractionProps,
    ) => Promise<JSONObject>,
    /*
     * Whether a project API key may call it too: what a build in CI signs in
     * with - and the status an answer goes out with, when it is not 200 (a
     * circuit breaker's stop, for a step that reads only the status code).
     */
    options: {
      allowsApiKey: boolean;
      /*
       * Has OneUptime's workers connect to a store, a BI tool or a cloud
       * account, or makes such a connection due: held back from a trial
       * without a card (Utils/Billing/TrialFeatureGate).
       */
      connectsToStore?: boolean | undefined;
      getStatusCode?:
        | ((answer: JSONObject, req: ExpressRequest) => number | null)
        | undefined;
    } = { allowsApiKey: false },
  ): void {
    this.router.post(
      route,
      UserMiddleware.getUserMiddleware,
      UserMiddleware.requireUserAuthentication,
      /*
       * A change or an action of Data Observability - every route but its reads -
       * is refused while the server has switched it off (#7479).
       */
      ...(permissions === READ_PERMISSIONS
        ? []
        : [ServerProductRoutes.refuseWhileOff(ProductKey.DataObservability)]),
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const props: DatabaseCommonInteractionProps =
            await CommonAPI.getDatabaseCommonInteractionProps(req);
          const projectId: ObjectID = options.allowsApiKey
            ? CommonAPI.assertAuthenticatedProjectPrincipal(props)
            : CommonAPI.assertAuthenticatedProjectMember(props);

          CommonAPI.assertPermittedInProject({
            databaseProps: props,
            allowedPermissions: permissions,
            errorMessage:
              "You do not have permission to do this in Data Observability.",
          });

          /*
           * An action that connects to a store, a BI tool or a cloud account,
           * or makes one due, is held back from a trial without a card
           * (Utils/Billing/TrialFeatureGate). Removing a store, and work on
           * what OneUptime already holds, are not.
           */
          if (options.connectsToStore) {
            await TrialFeatureGate.assertMayUse({
              projectId: projectId,
              feature: TrialHeldBackFeature.DataStores,
              props: props,
            });
          }

          const answer: JSONObject = await handler(projectId, req, props);
          const statusCode: number | null = options.getStatusCode
            ? options.getStatusCode(answer, req)
            : null;

          return Response.sendJsonObjectResponse(
            req,
            res,
            answer,
            statusCode ? { statusCode: new StatusCode(statusCode) } : undefined,
          );
        } catch (error) {
          next(error);
        }
      },
    );
  }

  // Whether a secret given matches the one kept, compared in constant time.
  private static isSameSecret(kept: string, given: string): boolean {
    const a: Buffer = Buffer.from(kept);
    const b: Buffer = Buffer.from(given);

    return a.length === b.length && crypto.timingSafeEqual(a, b);
  }

  // The :id of a database's route; a malformed one is a database not found.
  private static readStoreId(req: ExpressRequest): ObjectID {
    const id: string = String(req.params["id"] || "");

    if (!ObjectID.isValidUUID(id)) {
      throw new BadDataException(DATABASE_NOT_FOUND_MESSAGE);
    }

    return new ObjectID(id);
  }

  private static readId(req: ExpressRequest): ObjectID {
    const id: string = String(req.params["id"] || "");

    if (!ObjectID.isValidUUID(id)) {
      throw new BadDataException("Not found.");
    }

    return new ObjectID(id);
  }

  private static async readStore(
    projectId: ObjectID,
    req: ExpressRequest,
  ): Promise<DataStore> {
    const id: string = String(req.params["id"] || "");

    if (!ObjectID.isValidUUID(id)) {
      throw new BadDataException("Data store not found.");
    }

    const store: DataStore | null = await DataStoreService.findOneBy({
      query: {
        _id: new ObjectID(id),
        projectId,
        kind: new Includes([...COLLECTABLE_KINDS, ...OBJECT_STORE_KINDS]),
        tableHealthRemovedAt: QueryHelper.isNull(),
      },
      /*
       * Its name, and whether its tables are watched, for the audit log's
       * entry when that is what the request changes.
       */
      select: {
        _id: true,
        projectId: true,
        name: true,
        scanProbeId: true,
        tableHealthDatabaseServerId: true,
        isTableHealthEnabled: true,
      },
      props: { isRoot: true },
    });

    if (!store?.id) {
      throw new BadDataException("Data store not found.");
    }

    return store;
  }
}
