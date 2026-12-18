import {
  isObjectStoreKind,
  OBJECT_STORE_KINDS,
  readWatchedPaths,
} from "../../../Types/DataObservability/StoragePaths";
import TrialFeatureGate from "../Billing/TrialFeatureGate";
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
import ObjectID from "../../../Types/ObjectID";
import DataStoreService from "../../Services/DataStoreService";
import JobDeadline from "../JobDeadline";
import logger from "../Logger";
import {
  DATA_OBSERVABILITY_KINDS,
  getCollectorEngineOfKind,
} from "./DataObservabilityEngines";
import { TABLE_HEALTH_CLAIM_IN_MINUTES } from "./DataObservabilityProbeCollect";
import { queueTableHealthCollectionForEach } from "./DataObservabilityJobs";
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

// A store whose tables are due a collection on a worker.
export interface DueStoreCollection {
  projectId: ObjectID;
  dataStoreId: ObjectID;
}

// The most stores one claim takes (#12367).
export const STORES_CLAIMED_PER_CLAIM: number = 500;

/*
 * The most stores one run of the schedule claims, and how long it goes on
 * claiming: past either, what is still due is left to the next run, five
 * minutes on. Well inside the schedule's own time limit (four minutes), so
 * a store claimed is a store queued.
 */
export const MOST_STORES_CLAIMED_PER_RUN: number = 10_000;
export const CLAIM_RUN_BUDGET_IN_MS: number = 2 * 60 * 1000;

/*
 * Claims the stores due for a collection on a worker (#12367): a
 * self-managed database with a connection string saved, read by no probe
 * and no Database Agent; a BigQuery dataset a Google Cloud connection
 * found, read with its service account; a bucket a person named paths of,
 * listed with the cloud connection that found it. One is due when it has
 * never been collected or its next collection is now or before.
 *
 * Oldest due first - never collected first of all - so whatever the
 * backlog, the store that has waited longest is among those claimed: the
 * claim was an unsorted read of 100, whichever Postgres returned first.
 * Each is held in the same statement (its next collection moved
 * TABLE_HEALTH_CLAIM_IN_MINUTES on, until the collection sets its real
 * one), and a store another claim is holding is skipped (SKIP LOCKED).
 *
 * $1 now, $2 the kinds a worker collects with a connection string, $3
 * BigQuery's kind, $4 the bucket kinds, $5 how many, $6 held until.
 */
export const CLAIM_DUE_WORKER_STORES_STATEMENT: string = `WITH "due" AS (
  SELECT ds."_id" AS "_id", ds."projectId" AS "projectId", ds."nextTableHealthCollectionAt" AS "dueAt"
  FROM "DataStore" ds
  WHERE ds."deletedAt" IS NULL
    AND ds."isArchived" = false
    AND ds."isTableHealthEnabled" = true
    AND ds."projectId" IS NOT NULL
    AND (ds."nextTableHealthCollectionAt" IS NULL OR ds."nextTableHealthCollectionAt" <= $1::timestamptz)
    AND (
      (ds."kind" = ANY($2::text[]) AND ds."connectionString" IS NOT NULL
        AND ds."scanProbeId" IS NULL AND ds."tableHealthDatabaseServerId" IS NULL)
      OR (ds."kind" = $3 AND ds."connectionString" IS NULL AND ds."cloudConnectionId" IS NOT NULL)
      OR (ds."kind" = ANY($4::text[]) AND ds."watchedPaths" IS NOT NULL AND ds."cloudConnectionId" IS NOT NULL)
    )
  ORDER BY ds."nextTableHealthCollectionAt" ASC NULLS FIRST, ds."_id" ASC
  LIMIT $5
  FOR NO KEY UPDATE OF ds SKIP LOCKED
),
"claimed" AS (
  UPDATE "DataStore" AS ds
  SET "nextTableHealthCollectionAt" = $6::timestamptz
  FROM "due"
  WHERE ds."_id" = "due"."_id"
  RETURNING ds."_id"
)
SELECT "due"."_id"::text AS "_id", "due"."projectId"::text AS "projectId"
FROM "due"
INNER JOIN "claimed" ON "claimed"."_id" = "due"."_id"
ORDER BY "due"."dueAt" ASC NULLS FIRST, "due"."_id" ASC`;

export default class DataObservabilityRunner {
  // The stores due for a collection on a worker, oldest due first, each held so the next claim skips it.
  public static async claimDueStores(
    limit: number,
  ): Promise<Array<DueStoreCollection>> {
    if (limit <= 0) {
      return [];
    }

    const now: Date = OneUptimeDate.getCurrentDate();
    const rows: unknown = await DataStoreService.getRepository().manager.query(
      CLAIM_DUE_WORKER_STORES_STATEMENT,
      [
        now,
        [...DATA_OBSERVABILITY_KINDS],
        DataStoreKind.GcpBigQueryDataset,
        [...OBJECT_STORE_KINDS],
        Math.floor(limit),
        OneUptimeDate.addRemoveMinutes(now, TABLE_HEALTH_CLAIM_IN_MINUTES),
      ],
    );
    const claimed: Array<DueStoreCollection> = [];

    for (const row of Array.isArray(rows) ? rows : []) {
      const id: unknown = (row as { _id?: unknown })._id;
      const projectId: unknown = (row as { projectId?: unknown }).projectId;

      if (
        typeof id === "string" &&
        typeof projectId === "string" &&
        ObjectID.isValidUUID(id) &&
        ObjectID.isValidUUID(projectId)
      ) {
        claimed.push({
          projectId: new ObjectID(projectId),
          dataStoreId: new ObjectID(id),
        });
      }
    }

    return claimed;
  }

  /*
   * One run of the schedule (#12367): claims the due stores
   * STORES_CLAIMED_PER_CLAIM at a time, oldest due first, and queues each
   * claim's collections before the next, until none is left due,
   * MOST_STORES_CLAIMED_PER_RUN or CLAIM_RUN_BUDGET_IN_MS is reached, or
   * the run's deadline passes (its lease lost). It claimed 100 stores a run,
   * so an installation with 1,000 stores its workers collect had each
   * collected every 50 minutes, not every 5. A store claimed is always
   * queued: the run stops between claims. A claim the queue cannot take ends
   * the run: its stores are held, and claimed again once the hold lapses.
   * Returns how many were queued.
   */
  public static async claimAndQueueDueStores(
    deadline: JobDeadline = JobDeadline.none(),
  ): Promise<number> {
    const startedAt: number = Date.now();
    let queued: number = 0;

    while (queued < MOST_STORES_CLAIMED_PER_RUN) {
      if (deadline.hasPassed()) {
        logger.info(
          `DataObservability: the run's deadline passed with ${queued} collections queued; the stores still due are left to the next run.`,
        );

        return queued;
      }

      const asked: number = Math.min(
        STORES_CLAIMED_PER_CLAIM,
        MOST_STORES_CLAIMED_PER_RUN - queued,
      );
      const due: Array<DueStoreCollection> = await this.claimDueStores(asked);

      /*
       * Queued in one go (#12156). A claim the queue refuses (logged there)
       * ends the run: its stores are held, and claimed again once the hold
       * lapses.
       */
      if (
        due.length > 0 &&
        (await queueTableHealthCollectionForEach(due)) < due.length
      ) {
        return queued;
      }

      queued += due.length;

      if (due.length < asked) {
        return queued;
      }

      if (Date.now() - startedAt >= CLAIM_RUN_BUDGET_IN_MS) {
        logger.info(
          `DataObservability: queued ${queued} collections, as many as one run has time for; the stores still due are left to the next run.`,
        );

        return queued;
      }
    }

    logger.info(
      `DataObservability: queued ${queued} collections, the most one run claims; the stores still due are left to the next run.`,
    );

    return queued;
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

    /*
     * Collecting here connects OneUptime's own workers to the store: held
     * back from a trial without a card (TrialFeatureGate), for stores saved
     * before that was asked too.
     */
    if (!(await TrialFeatureGate.mayUse(projectId))) {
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
