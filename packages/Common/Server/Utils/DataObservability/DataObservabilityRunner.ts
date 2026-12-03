import {
  isObjectStoreKind,
  OBJECT_STORE_KINDS,
  readWatchedPaths,
} from "../../../Types/DataObservability/StoragePaths";
import { createAwsObjectStoreReader } from "../DataSecurity/Cloud/Aws/AwsDataSecurityReader";
import { createAzureBlobObjectStoreReader } from "../DataSecurity/Cloud/Azure/AzureDataSecurityReader";
import { ObjectStoreReader } from "../DataSecurity/Cloud/DataSecurityCloudTypes";
import { createGcsObjectStoreReader } from "../DataSecurity/Cloud/Gcp/GcpDataSecurityReader";
import { collectStoragePaths } from "./StoragePathCollector";
import CloudConnection from "../../../Models/DatabaseModels/CloudConnection";
import DataStore from "../../../Models/DatabaseModels/DataStore";
import { DataStoreKind } from "../../../Types/DataSecurity/DataStoreKind";
import CloudConnectionService from "../../Services/CloudConnectionService";
import {
  CloudConnectionSettings,
  readCloudSetting,
} from "../CloudConnection/CloudConnectorTypes";
import { buildBigQueryConnectionString } from "./BigQueryApi";
import OneUptimeDate from "../../../Types/Date";
import Includes from "../../../Types/BaseDatabase/Includes";
import ObjectID from "../../../Types/ObjectID";
import DataStoreService from "../../Services/DataStoreService";
import QueryHelper from "../../Types/Database/QueryHelper";
import {
  DATA_OBSERVABILITY_KINDS,
  getCollectorEngineOfKind,
} from "./DataObservabilityEngines";
import { TABLE_HEALTH_CLAIM_IN_MINUTES } from "./DataObservabilityProbeCollect";
import { assertDatabaseConnectionAllowed } from "./DatabaseConnectionGuard";
import DataCheckIngest from "./DataCheckIngest";
import DataCheckPlanner, { DataCheckPlan } from "./DataCheckPlanner";
import {
  collectTableHealth,
  DEFAULT_COLLECT_OPTIONS,
  getQueryHistoryLookbackInSeconds,
  TableHealthSnapshot,
} from "./TableHealthCollector";
import TableHealthIngest, {
  IngestStore,
  TableHealthIngestResult,
} from "./TableHealthIngest";
import { readSkippedTables } from "../../../Types/DataObservability/SkippedTables";
import { readWatchedDataverseTables } from "../../../Types/DataObservability/DataverseWatchedTables";

/*
 * TABLE HEALTH COLLECTED BY ONEUPTIME'S OWN WORKERS.
 *
 * A self-managed database with a connection string saved on its store is
 * collected here; one scanned by a probe is collected by that probe
 * (DataObservabilityProbeCollect) and never here, so its connection string
 * never has to leave the customer's network. Every five minutes the
 * schedule claims the stores that are due and queues a job for each
 * (Jobs/DataObservability); the job collects the store and records what
 * it found (TableHealthIngest).
 */
export default class DataObservabilityRunner {
  // The stores due for a collection on a worker, each held so the next schedule skips it.
  public static async claimDueStores(
    limit: number,
  ): Promise<Array<{ projectId: ObjectID; dataStoreId: ObjectID }>> {
    const now: Date = OneUptimeDate.getCurrentDate();
    const stores: Array<DataStore> = await DataStoreService.findBy({
      query: {
        isArchived: false,
        isTableHealthEnabled: true,
        kind: new Includes([...DATA_OBSERVABILITY_KINDS]),
        connectionString: QueryHelper.notNull(),
        scanProbeId: QueryHelper.isNull(),
        // Read by its Database Agent (#11148), however Data Security samples it.
        tableHealthDatabaseServerId: QueryHelper.isNull(),
        nextTableHealthCollectionAt: QueryHelper.lessThanEqualToOrNull(now),
      },
      select: { _id: true, projectId: true },
      skip: 0,
      limit,
      props: { isRoot: true },
    });

    // BigQuery datasets a Google Cloud connection found: collected with its service account.
    if (stores.length < limit) {
      stores.push(
        ...(await DataStoreService.findBy({
          query: {
            isArchived: false,
            isTableHealthEnabled: true,
            kind: DataStoreKind.GcpBigQueryDataset,
            connectionString: QueryHelper.isNull(),
            cloudConnectionId: QueryHelper.notNull(),
            nextTableHealthCollectionAt: QueryHelper.lessThanEqualToOrNull(now),
          },
          select: { _id: true, projectId: true },
          skip: 0,
          limit: limit - stores.length,
          props: { isRoot: true },
        })),
      );
    }

    // Buckets a person named paths of: listed with the cloud connection that found them.
    if (stores.length < limit) {
      stores.push(
        ...(await DataStoreService.findBy({
          query: {
            isArchived: false,
            isTableHealthEnabled: true,
            kind: new Includes([...OBJECT_STORE_KINDS]),
            watchedPaths: QueryHelper.notNull(),
            cloudConnectionId: QueryHelper.notNull(),
            nextTableHealthCollectionAt: QueryHelper.lessThanEqualToOrNull(now),
          },
          select: { _id: true, projectId: true },
          skip: 0,
          limit: limit - stores.length,
          props: { isRoot: true },
        })),
      );
    }

    const claimed: Array<{ projectId: ObjectID; dataStoreId: ObjectID }> = [];

    for (const store of stores) {
      if (!store.id || !store.projectId) {
        continue;
      }

      // Held until the collection sets its real next time.
      await DataStoreService.updateColumnsByIdWithoutHooks({
        id: store.id,
        data: {
          nextTableHealthCollectionAt: OneUptimeDate.addRemoveMinutes(
            now,
            TABLE_HEALTH_CLAIM_IN_MINUTES,
          ),
        } as never,
      });

      claimed.push({ projectId: store.projectId, dataStoreId: store.id });
    }

    return claimed;
  }

  public static async collectStore(
    projectId: ObjectID,
    dataStoreId: ObjectID,
  ): Promise<TableHealthIngestResult | null> {
    const store: DataStore | null = await DataStoreService.findOneBy({
      query: { _id: dataStoreId, projectId },
      select: {
        _id: true,
        name: true,
        kind: true,
        connectionString: true,
        scanExclusions: true,
        scanProbeId: true,
        tableHealthDatabaseServerId: true,
        isTableHealthEnabled: true,
        isArchived: true,
        cloudConnectionId: true,
        cloudAccountNumber: true,
        region: true,
        tableHealthCollectedAt: true,
        tableHealthSkippedTables: true,
        watchedPaths: true,
        watchedTables: true,
      },
      props: { isRoot: true },
    });

    if (
      !store?.id ||
      store.isArchived ||
      store.isTableHealthEnabled === false
    ) {
      return null;
    }

    // A probe's store is collected by its probe, and a Database Agent's by its agent (#11148).
    if (store.scanProbeId || store.tableHealthDatabaseServerId) {
      return null;
    }

    if (isObjectStoreKind(store.kind)) {
      return await this.collectWatchedPaths(projectId, store);
    }

    const engine: ReturnType<typeof getCollectorEngineOfKind> =
      getCollectorEngineOfKind(store.kind);

    if (!engine) {
      return null;
    }

    const connectionString: string | null =
      store.connectionString ||
      (engine === "bigquery"
        ? await this.readCloudBigQueryConnection(projectId, store)
        : null);

    if (!connectionString) {
      await TableHealthIngest.recordFailure({
        storeId: store.id,
        error:
          engine === "bigquery"
            ? "This dataset's Google Cloud connection is off, gone, or holds no service account key. Turn it on, or save a connection on the store."
            : "No connection string is saved on this store. Save one, or have a probe collect it with an environment variable.",
      });
      return null;
    }

    let snapshot: TableHealthSnapshot;

    // The store's checks that are due run in the same session.
    const plan: DataCheckPlan = await DataCheckPlanner.planDueChecks({
      dataStoreId: store.id,
      engine,
      now: OneUptimeDate.getCurrentDate(),
    });

    try {
      await assertDatabaseConnectionAllowed({ engine, connectionString });

      snapshot = await collectTableHealth(
        { engine, connectionString },
        {
          ...DEFAULT_COLLECT_OPTIONS,
          checks: plan.planned,
          freshnessReads: plan.freshnessReads,
          waitWhenBusy: plan.waitWhenBusy,
          queryHistoryLookbackInSeconds: getQueryHistoryLookbackInSeconds(
            store.tableHealthCollectedAt,
            OneUptimeDate.getCurrentDate(),
          ),
          exclusions: (store.scanExclusions || []).filter(
            (exclusion: unknown): exclusion is string => {
              return typeof exclusion === "string";
            },
          ),
          // What the database refused at earlier collections, skipped until each one's next try (#9541).
          skippedTables: readSkippedTables(
            store.tableHealthSkippedTables,
            OneUptimeDate.getCurrentDate(),
          ),
          // A Dataverse environment's tables named on its Settings page (#12552).
          watchedTables: readWatchedDataverseTables(store.watchedTables),
        },
      );
    } catch (error) {
      const message: string =
        error instanceof Error ? error.message : String(error);

      // recordFailure logs it, as it does a probe's.
      await TableHealthIngest.recordFailure({
        storeId: store.id,
        error: message,
      });
      return null;
    }

    const ingestStore: IngestStore = {
      id: store.id,
      projectId,
      name: store.name || "",
      kind: store.kind || "",
    };
    const result: TableHealthIngestResult =
      await TableHealthIngest.recordSnapshot({
        store: ingestStore,
        snapshot,
      });

    await DataCheckIngest.recordResults({
      store: ingestStore,
      results: [...plan.refused, ...(snapshot.checkResults || [])],
      collectedAt: OneUptimeDate.fromString(snapshot.collectedAt),
    });

    return result;
  }

  // A bucket's watched paths, listed with the cloud connection that found it.
  private static async collectWatchedPaths(
    projectId: ObjectID,
    store: DataStore,
  ): Promise<TableHealthIngestResult | null> {
    const paths: Array<string> = readWatchedPaths(store.watchedPaths);

    if (paths.length === 0 || !store.id) {
      return null;
    }

    const connection: CloudConnection | null = store.cloudConnectionId
      ? await CloudConnectionService.findOneBy({
          query: { _id: store.cloudConnectionId, projectId },
          select: {
            _id: true,
            projectId: true,
            provider: true,
            isEnabled: true,
            config: true,
            secrets: true,
          },
          props: { isRoot: true },
        })
      : null;

    if (!connection?.id || connection.isEnabled === false) {
      await TableHealthIngest.recordFailure({
        storeId: store.id,
        error: "This bucket's cloud connection is off or gone.",
      });
      return null;
    }

    const settings: CloudConnectionSettings =
      await CloudConnectionService.getConnectorSettings(connection);
    const connectionId: ObjectID = connection.id;
    const name: string = store.name || "";

    return await TableHealthIngest.recordSnapshot({
      store: { id: store.id, projectId, name, kind: store.kind || "" },
      snapshot: await collectStoragePaths({
        kind: store.kind,
        storeName: name,
        paths,
        now: OneUptimeDate.getCurrentDate(),
        openReader: (container: string): ObjectStoreReader => {
          if (store.kind === DataStoreKind.AwsS3Bucket) {
            return createAwsObjectStoreReader(settings, {
              connectionId,
              bucket: name,
              region: store.region || "us-east-1",
              accountNumber: store.cloudAccountNumber || "",
            });
          }

          if (store.kind === DataStoreKind.GcpStorageBucket) {
            return createGcsObjectStoreReader(settings, {
              connectionId: connectionId.toString(),
              bucket: name,
            });
          }

          return createAzureBlobObjectStoreReader(settings, {
            connectionId: connectionId.toString(),
            accountName: name,
            containerName: container,
          });
        },
      }),
    });
  }

  /*
   * A dataset a Google Cloud connection found, as BigQueryApi connects to
   * it: its project, its name, its location, and the connection's own
   * service account - read here for this collection and kept nowhere.
   */
  private static async readCloudBigQueryConnection(
    projectId: ObjectID,
    store: DataStore,
  ): Promise<string | null> {
    if (!store.cloudConnectionId || !store.cloudAccountNumber || !store.name) {
      return null;
    }

    const connection: CloudConnection | null =
      await CloudConnectionService.findOneBy({
        query: { _id: store.cloudConnectionId, projectId },
        select: {
          _id: true,
          projectId: true,
          provider: true,
          isEnabled: true,
          config: true,
          secrets: true,
        },
        props: { isRoot: true },
      });

    if (!connection || connection.isEnabled === false) {
      return null;
    }

    const settings: CloudConnectionSettings =
      await CloudConnectionService.getConnectorSettings(connection);
    const serviceAccountJson: string = readCloudSetting(
      settings.secrets,
      "serviceAccountJson",
    );

    if (!serviceAccountJson) {
      return null;
    }

    return buildBigQueryConnectionString({
      projectId: store.cloudAccountNumber,
      dataset: store.name,
      location: store.region || null,
      serviceAccountJson,
    });
  }
}
