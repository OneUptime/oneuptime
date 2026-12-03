import CloudConnection from "../../../Models/DatabaseModels/CloudConnection";
import {
  CloudAddedMetric,
  readCloudAddedMetrics,
} from "../../../Types/Cloud/CloudAddedMetrics";
import { CloudProvider } from "../../../Types/Cloud/CloudPlatform";
import { CloudConnectionDefinition } from "../../../Types/CloudConnection/CloudConnectionCatalog";
import {
  CloudStreamSummary,
  getStreamedMetricKeys,
  readCloudStreamSummary,
} from "../../../Types/CloudConnection/CloudStream";
import {
  AwsStreamCoverage,
  NO_AWS_STREAM_COVERAGE,
  getAwsStreamCoverage,
} from "../../../Types/CloudConnection/CloudStreamStack";
import {
  CloudConnectionFailureKind,
  CloudConnectionReadStatus,
  CloudConnectionReadSummary,
  readCloudConnectionReadSummary,
} from "../../../Types/CloudConnection/CloudConnectionTest";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import CloudAppService from "../../Services/CloudAppService";
import CloudConnectionService, {
  Service as CloudConnectionServiceClass,
} from "../../Services/CloudConnectionService";
import DataSourceHttpFetch from "../DataSource/HttpFetch";
import LlmConnectionPullRunner from "../LlmObservability/LlmConnectionPullRunner";
import LlmProviderError from "../LlmObservability/LlmProviderError";
import logger from "../Logger";
import {
  COLLECTOR_QUEUE_LOOKBACK_MS,
  CollectorMessagingQueues,
  CollectorMessagingQueuesFinder,
  NO_COLLECTOR_QUEUES,
  getSplitMessagingMetricNames,
  withoutCollectorQueues,
} from "./CloudCollectorQueues";
import { findCollectorMessagingQueues } from "./CloudCollectorQueuesReader";
import CloudConnectionResourceSync, {
  CloudConnectionSyncResult,
  getResourceBudgetWarning,
} from "./CloudConnectionResourceSync";
import CloudConnectionLanes, {
  CloudChangesLaneOutcome,
  CloudCostsLaneOutcome,
  CloudInventoryLaneOutcome,
  CloudSavingsLaneOutcome,
} from "./CloudConnectionLanes";
import CloudConnectionScheduler from "./CloudConnectionScheduler";
import CloudConnectorRegistry from "./CloudConnectorRegistry";
import CloudResourceReadingsWriter, {
  CollectedCloudReadings,
} from "./CloudResourceReadings";
import CloudRetiredMetricReads from "./CloudRetiredMetricReads";
import CloudStreamReadings from "./CloudStreamReadings";
import { withoutStreamedMetrics } from "./CloudStreamedMetrics";
import {
  CloudConnectionPullState,
  CloudConnectionSettings,
  CloudConnector,
  CloudConnectorTransport,
  CloudReadResult,
  getCloudSecretValues,
} from "./CloudConnectorTypes";

/*
 * ONE READ OF ONE CLOUD CONNECTION.
 *
 * The worker runs it for every connection that is due (Workers job
 * CloudConnection:Read); "Read now" queues it at once. A read:
 *
 *   1. holds to the project's plan: a reseller plan without telemetry
 *      features reads nothing, and nor does an installation that turned
 *      telemetry ingestion off;
 *   2. makes sure the connection has its own telemetry service;
 *   3. reads the cloud (CloudConnector.read) through the SSRF-guarded
 *      fetch: the resources, and their key metrics since the last read;
 *   4. keeps the resources (CloudConnectionResourceSync) - created and
 *      linked before their metrics land, so they carry the cloud's names -
 *      and hands the metrics to the metrics ingest (the importer the App
 *      gives it), exactly as a collector's cloud receiver would - but for
 *      the namespaces the connection's streams deliver lately
 *      (CloudStreamedMetrics), which the stream writes instead, and the
 *      queues and topics a collector's azure_monitor receiver delivers
 *      lately (CloudCollectorQueues), which the collector writes instead;
 *   5. on their own slower beat, lists every resource of the accounts (the
 *      inventory) and keeps the connection's cloud accounts
 *      (CloudConnectionLanes);
 *   6. on their own beat again, reads what the accounts cost and the ways
 *      to spend less (the costs and savings lanes), and checks the
 *      project's budgets against the costs;
 *   7. keeps, on each resource, the newest of the metrics that say whether
 *      it is well, and what its rules find in them (CloudResourceReadings) -
 *      from the read, and from what an AWS account's streams delivered
 *      (CloudStreamReadings), which the read then need not read;
 *   8. records the outcome on the connection: when it read, what it found,
 *      the error (secrets removed), where it got to and when it reads next.
 *
 * A failure never escapes as anything but a recorded outcome, and the
 * bookkeeping write itself is guarded, so one connection's trouble never
 * stops the others.
 */

// One read stops after this many cloud API calls, or this long.
export const CLOUD_READ_MAX_REQUESTS: number = 3000;
export const CLOUD_READ_MAX_DURATION_MS: number = 6 * 60 * 1000;
/*
 * A read is over this long after it starts - a little inside the job's own
 * timeout (CLOUD_CONNECTION_PULL_JOB_TIMEOUT_MS) - so its slower lanes stop
 * before the job is stopped under them.
 */
export const CLOUD_READ_DEADLINE_MS: number = 8 * 60 * 1000 + 30 * 1000;
// After a failure the next read waits at least this long.
const RETRY_AFTER_FAILURE_MS: number = 15 * 60 * 1000;
// After a refused credential, the next read waits this long.
const RETRY_AFTER_REFUSED_CREDENTIAL_MS: number = 60 * 60 * 1000;
// A read that stopped part way continues this soon.
const CONTINUE_AFTER_MS: number = 60 * 1000;
// A plan or installation without telemetry is asked again a day later.
const RETRY_AFTER_PLAN_MS: number = 24 * 60 * 60 * 1000;

/*
 * Hands an OTLP/JSON metrics export to the metrics ingest of the project.
 * The App passes OtelMetricsIngestService; tests pass a fake.
 */
export type CloudMetricsImporter = (data: {
  projectId: ObjectID;
  payload: JSONObject;
}) => Promise<void>;

export interface CloudConnectionPullDependencies {
  importMetrics: CloudMetricsImporter;
  transport?: CloudConnectorTransport | undefined;
  now?: (() => Date) | undefined;
  sleep?: ((milliseconds: number) => Promise<void>) | undefined;
  // Which queues a collector delivered lately: the stored metrics, unless a test's.
  findCollectorQueues?: CollectorMessagingQueuesFinder | undefined;
  /*
   * What the read keeps reading of a deprecated metric, for the monitors and
   * charts still on it: the project's (CloudRetiredMetricReads), unless a test's.
   */
  findRetiredMetricReads?: CloudRetiredMetricReadsFinder | undefined;
  /*
   * Ties the project's apps to the cloud resources they run as once a read
   * has kept them (#10407, #6794): CloudAppService's, unless a test's.
   */
  linkAppPlatformResources?: AppPlatformResourceLinker | undefined;
}

export type AppPlatformResourceLinker = (data: {
  projectId: ObjectID;
}) => Promise<unknown>;

export type CloudRetiredMetricReadsFinder = (data: {
  projectId: ObjectID;
  provider: CloudProvider | string | undefined;
  now: Date;
}) => Promise<Array<CloudAddedMetric>>;

// Said when the read could not tell which queues a collector reads.
export const COLLECTOR_QUEUES_UNKNOWN_WARNING: string =
  "Could not tell which queues and topics a collector already reads, so this read wrote all of them.";

export interface CloudConnectionPullOutcome {
  status: CloudConnectionReadStatus | "skipped";
  result: JSONObject;
  error?: string | undefined;
}

export default class CloudConnectionPullRunner {
  public static readPullState(value: unknown): CloudConnectionPullState {
    return value && typeof value === "object" && !Array.isArray(value)
      ? (value as CloudConnectionPullState)
      : {};
  }

  // When a connection that just read is read next.
  public static nextPullAt(data: {
    now: Date;
    intervalInMinutes: number;
    outcome: CloudConnectionReadStatus;
    failureKind?: CloudConnectionFailureKind | undefined;
  }): Date {
    if (data.outcome === "partial") {
      return new Date(data.now.getTime() + CONTINUE_AFTER_MS);
    }

    const interval: number = Math.max(1, data.intervalInMinutes) * 60 * 1000;

    if (data.outcome === "failed") {
      const wait: number =
        data.failureKind === CloudConnectionFailureKind.Authentication ||
        data.failureKind === CloudConnectionFailureKind.Permission
          ? RETRY_AFTER_REFUSED_CREDENTIAL_MS
          : Math.max(interval, RETRY_AFTER_FAILURE_MS);

      return new Date(data.now.getTime() + wait);
    }

    return new Date(data.now.getTime() + interval);
  }

  /*
   * What a read keeps reading of a deprecated metric for what still reads
   * it: a lookup that fails reads none this time, and is logged - the read
   * itself goes on.
   */
  public static async findRetiredReads(data: {
    projectId: ObjectID;
    provider: CloudProvider | string | undefined;
    now: Date;
    find: CloudRetiredMetricReadsFinder;
  }): Promise<Array<CloudAddedMetric>> {
    try {
      return await data.find({
        projectId: data.projectId,
        provider: data.provider,
        now: data.now,
      });
    } catch (err) {
      logger.error(
        `CloudConnectionPullRunner: could not tell which deprecated metrics project ${data.projectId.toString()} still reads:`,
      );
      logger.error(err);

      return [];
    }
  }

  /*
   * The queues and topics a collector delivered lately, of the Service Bus
   * and Event Hubs metrics a read split per queue: none when it split
   * none (nothing is looked up). A lookup that fails leaves nothing out,
   * and says so: a queue counted twice for one read, never one missing.
   */
  public static async findCollectorQueues(data: {
    projectId: ObjectID;
    payloads: Array<JSONObject>;
    now: Date;
    find: CollectorMessagingQueuesFinder;
  }): Promise<{ queues: CollectorMessagingQueues; warning: string | null }> {
    const metricNames: Array<string> = getSplitMessagingMetricNames(
      data.payloads,
    );

    if (metricNames.length === 0) {
      return { queues: NO_COLLECTOR_QUEUES, warning: null };
    }

    try {
      return {
        queues: await data.find({
          projectId: data.projectId,
          metricNames,
          since: new Date(data.now.getTime() - COLLECTOR_QUEUE_LOOKBACK_MS),
          until: data.now,
        }),
        warning: null,
      };
    } catch (error) {
      logger.error(
        `Cloud connection read: the queues a collector reads could not be looked up: ${
          error instanceof Error ? error.message : String(error)
        }`,
      );

      return {
        queues: NO_COLLECTOR_QUEUES,
        warning: COLLECTOR_QUEUES_UNKNOWN_WARNING,
      };
    }
  }

  /*
   * The project's apps tied to the cloud resources they run as (#10407,
   * #6794), after a read: a failure is logged, and the hourly sweep links
   * again.
   */
  public static async linkAppPlatformResources(data: {
    projectId: ObjectID;
    link?: AppPlatformResourceLinker | undefined;
  }): Promise<void> {
    try {
      await (
        data.link ||
        ((linkData: { projectId: ObjectID }): Promise<number> => {
          return CloudAppService.linkPlatformResourcesSafely(linkData);
        })
      )({ projectId: data.projectId });
    } catch (error) {
      logger.error(
        `Cloud connection read: the apps of project ${data.projectId.toString()} could not be tied to the cloud resources they run as: ${
          error instanceof Error ? error.message : String(error)
        }`,
      );
    }
  }

  public static async run(
    connectionId: ObjectID,
    dependencies: CloudConnectionPullDependencies,
  ): Promise<CloudConnectionPullOutcome> {
    /*
     * The read's clock. The read is "now" for its windows and cursors, but
     * every request it makes is signed with the time it is sent: a read
     * runs for minutes, and AWS refuses a signature more than five minutes
     * old - as an unknown credential, which would fail the whole read.
     */
    const clock: () => Date =
      dependencies.now ||
      ((): Date => {
        return new Date();
      });
    const now: Date = clock();
    const startedAt: number = Date.now();

    const connection: CloudConnection | null =
      await CloudConnectionService.findOneById({
        id: connectionId,
        select: {
          _id: true,
          projectId: true,
          name: true,
          provider: true,
          config: true,
          secrets: true,
          isEnabled: true,
          serviceId: true,
          pullState: true,
          lastPullResult: true,
          streamKeyCreatedAt: true,
          streamSummary: true,
          addedMetrics: true,
        },
        props: { isRoot: true },
      });

    if (!connection || !connection.projectId || !connection.isEnabled) {
      return { status: "skipped", result: { reason: "not enabled" } };
    }

    const definition: CloudConnectionDefinition =
      CloudConnectionServiceClass.getDefinitionOrThrow(connection.provider);
    const interval: number = CloudConnectionScheduler.intervalOf(connection);
    const previous: CloudConnectionReadSummary | undefined =
      readCloudConnectionReadSummary(connection.lastPullResult);

    if (
      !(await LlmConnectionPullRunner.isTelemetryAllowed(connection.projectId))
    ) {
      const message: string =
        "Cloud connections are not part of this project's plan, or telemetry ingestion is turned off.";

      await CloudConnectionPullRunner.record(connection.id!, {
        lastPulledAt: now,
        lastError: message,
        nextPullAt: new Date(now.getTime() + RETRY_AFTER_PLAN_MS),
      });

      return { status: "skipped", result: { reason: "plan" }, error: message };
    }

    let settings: CloudConnectionSettings | null = null;

    try {
      const service: { serviceId: ObjectID; serviceName: string } =
        await CloudConnectionService.ensureTelemetryService(connection);

      settings = await CloudConnectionService.getConnectorSettings(connection);

      const connector: CloudConnector = CloudConnectorRegistry.getConnector(
        definition.provider,
      );
      const transport: CloudConnectorTransport =
        dependencies.transport ||
        DataSourceHttpFetch.fetch.bind(DataSourceHttpFetch);

      // What the connection holds, as the read knows it: not the tags an inventory compares (#12360).
      const linked: Awaited<
        ReturnType<typeof CloudConnectionResourceSync.loadHeld>
      > = await CloudConnectionResourceSync.loadHeld({
        projectId: connection.projectId,
        connectionId: connection.id!,
      });

      /*
       * What the connection's streams deliver lately - only while it has a
       * stream key: once Stop streaming refuses what its streams deliver,
       * the read reads and writes everything again at once. An AWS stream
       * writes each key metric its stack carries (CloudStreamStack): the
       * read leaves those out of what it writes and out of what it reads -
       * one a resource's health is judged from only while the stream's
       * readings of its account and Region are fresh (below).
       */
      const streamSummary: CloudStreamSummary | null =
        connection.streamKeyCreatedAt
          ? readCloudStreamSummary(connection.streamSummary)
          : null;
      const awsCoverage: AwsStreamCoverage = streamSummary
        ? getAwsStreamCoverage({ summary: streamSummary, now })
        : NO_AWS_STREAM_COVERAGE;
      /*
       * What those streams said of the resources' readings lately
       * (CloudStreamReadings), for an AWS connection that streams: the
       * read leaves to the stream the metrics health is judged from where
       * they are fresh, and the readings are written from both. Nothing to
       * ask of one that does not stream.
       */
      const streamed: {
        readings: Map<string, CollectedCloudReadings>;
        freshSources: Set<string>;
      } | null =
        connection.provider === CloudProvider.AWS && awsCoverage.size > 0
          ? await CloudStreamReadings.load({
              connectionId: connection.id!.toString(),
              now,
            })
          : null;

      /*
       * A deprecated metric a monitor or a chart of the project still reads
       * is read of the resources it reads, as an addition of its own, until
       * it is moved (CloudRetiredMetricReads, #9739's gap).
       */
      const retiredReads: Array<CloudAddedMetric> =
        await CloudConnectionPullRunner.findRetiredReads({
          projectId: connection.projectId,
          provider: connection.provider,
          now,
          find:
            dependencies.findRetiredMetricReads ||
            CloudRetiredMetricReads.find.bind(CloudRetiredMetricReads),
        });

      const read: CloudReadResult = await connector.read(settings, {
        transport,
        now: clock,
        sleep: dependencies.sleep,
        state: CloudConnectionPullRunner.readPullState(connection.pullState),
        serviceName: service.serviceName,
        connectionId: connection.id!.toString(),
        maxRequests: CLOUD_READ_MAX_REQUESTS,
        maxDurationMs: CLOUD_READ_MAX_DURATION_MS,
        knownResources: CloudConnectionResourceSync.toKnownResources(linked),
        awsStreamCoverage: awsCoverage,
        ...(streamed
          ? { awsStreamedReadingSources: streamed.freshSources }
          : {}),
        // What people added to the reads, beyond the key metrics.
        addedMetrics: [
          ...readCloudAddedMetrics(connection.addedMetrics),
          ...retiredReads,
        ],
      });

      // The resources first, so their metrics land on rows with the cloud's names.
      const synced: CloudConnectionSyncResult =
        await CloudConnectionResourceSync.sync({
          projectId: connection.projectId,
          connectionId: connection.id!,
          linked,
          discovered: read.resources,
          completelyListedAccounts: read.completelyListedAccounts,
        });

      /*
       * What a stream delivered lately is the stream's to write: the read
       * leaves out the datapoints the stream writes in its place
       * (CloudStreamedMetrics: an AWS key metric the stack carries; never
       * an Azure metric a diagnostic setting cannot export, nor a Service
       * Bus or Event Hubs namespace's), and keeps them for the resources'
       * readings below.
       */
      const streamedKeys: Set<string> = streamSummary
        ? getStreamedMetricKeys({ summary: streamSummary, now })
        : new Set<string>();
      let pointsLeftToStreams: number = 0;

      /*
       * A queue or topic a collector delivered lately is the collector's
       * (CloudCollectorQueues): the read leaves its series out of what it
       * writes - per queue and per metric - so no queue is counted twice,
       * and keeps them for the resources' readings below. Where a collector
       * sent a namespace's own total of a metric, the read's queues' series
       * of it are written off the namespace, whose totals are then the
       * collector's alone.
       */
      const collector: {
        queues: CollectorMessagingQueues;
        warning: string | null;
      } = await CloudConnectionPullRunner.findCollectorQueues({
        projectId: connection.projectId,
        payloads: read.payloads,
        now,
        find: dependencies.findCollectorQueues || findCollectorMessagingQueues,
      });
      let pointsLeftToCollectors: number = 0;

      for (const payload of read.payloads) {
        const toWrite: { payload: JSONObject | null; leftOut: number } =
          withoutStreamedMetrics({
            payload,
            streamedKeys,
            awsCoverage,
          });

        pointsLeftToStreams += toWrite.leftOut;

        if (!toWrite.payload) {
          continue;
        }

        const ownToWrite: { payload: JSONObject | null; leftOut: number } =
          withoutCollectorQueues({
            payload: toWrite.payload,
            collector: collector.queues,
          });

        pointsLeftToCollectors += ownToWrite.leftOut;

        if (!ownToWrite.payload) {
          continue;
        }

        await dependencies.importMetrics({
          projectId: connection.projectId,
          payload: ownToWrite.payload,
        });
      }

      const warnings: Array<string> = [...read.warnings];

      if (collector.warning) {
        warnings.push(collector.warning);
      }

      if (synced.hasMore) {
        warnings.push(
          "More resources were found than one read adds: the next read adds the rest.",
        );
      }

      // The inventory and the accounts, on their own beat.
      const state: CloudConnectionPullState = { ...read.nextState };
      const inventory: CloudInventoryLaneOutcome =
        await CloudConnectionLanes.runInventory({
          projectId: connection.projectId,
          connectionId: connection.id!,
          connector,
          settings,
          state,
          transport,
          now,
          clock,
          deadlineMs: startedAt + CLOUD_READ_DEADLINE_MS,
          sleep: dependencies.sleep,
        });

      warnings.push(...inventory.warnings);

      /*
       * The project's budget refused new resources: said once, and not a
       * reason to read again within a minute - the next read is on the
       * connection's interval, and adds them once some are archived.
       */
      if (synced.budgetReached || inventory.synced?.budgetReached) {
        warnings.push(getResourceBudgetWarning());
      }

      // What changed, after the inventory: a just-listed resource is matched.
      const changes: CloudChangesLaneOutcome =
        await CloudConnectionLanes.runChanges({
          projectId: connection.projectId,
          provider: definition.provider,
          connectionId: connection.id!,
          connector,
          settings,
          state,
          transport,
          now,
          clock,
          deadlineMs: startedAt + CLOUD_READ_DEADLINE_MS,
          sleep: dependencies.sleep,
        });

      warnings.push(...changes.warnings);

      await CloudConnectionLanes.keepAccounts({
        projectId: connection.projectId,
        connectionId: connection.id!,
        provider: definition.provider,
        accountIds: read.accounts,
        named: inventory.accounts,
        listedInFull: inventory.listedInFull,
        listedAt: now,
        recount:
          inventory.ran ||
          synced.newResources > 0 ||
          synced.archivedResources > 0,
      });

      /*
       * What the accounts cost and how to spend less, on their own slower
       * beat, once the accounts have their rows: costs every twelve hours
       * (the project's budgets are checked against them), the ways to spend
       * less once a day.
       */
      const costs: CloudCostsLaneOutcome = await CloudConnectionLanes.runCosts({
        projectId: connection.projectId,
        provider: definition.provider,
        connectionId: connection.id!,
        connector,
        settings,
        state,
        transport,
        now,
        clock,
        deadlineMs: startedAt + CLOUD_READ_DEADLINE_MS,
        sleep: dependencies.sleep,
        // A queued account is read at the first read from when it may be.
        readIntervalMs: interval * 60 * 1000,
      });

      warnings.push(...costs.warnings);

      const savings: CloudSavingsLaneOutcome =
        await CloudConnectionLanes.runSavings({
          projectId: connection.projectId,
          provider: definition.provider,
          connectionId: connection.id!,
          connector,
          settings,
          state,
          transport,
          now,
          clock,
          deadlineMs: startedAt + CLOUD_READ_DEADLINE_MS,
          sleep: dependencies.sleep,
        });

      warnings.push(...savings.warnings);

      /*
       * What each resource's newest metrics say of it - its readings and
       * the severity of what its rules find - once every resource of this
       * read has its row.
       */
      await CloudResourceReadingsWriter.writeFromPayloads({
        projectId: connection.projectId,
        connectionId: connection.id!,
        payloads: read.payloads,
        writtenAt: now,
        ...(streamed && streamed.readings.size > 0
          ? { streamedReadings: streamed.readings }
          : {}),
      });

      /*
       * The project's apps tied to the cloud resources they run as again
       * (#10407): an App Service site or slot or a Container App an Azure
       * read listed, a Cloud Run or App Engine service a Google Cloud one
       * did, an App Runner or ECS service an AWS one did (#6794), is
       * matched, and one it archived - gone from its account, or moved,
       * which gives it a new id - lets its app go. Never fails the read.
       */
      await CloudConnectionPullRunner.linkAppPlatformResources({
        projectId: connection.projectId,
        link: dependencies.linkAppPlatformResources,
      });

      // What the connection holds after the last sync of this read.
      const held: CloudConnectionSyncResult = inventory.synced || synced;

      // A read with resources left to add carries on within a minute.
      const status: CloudConnectionReadStatus =
        read.complete && !synced.hasMore && !inventory.synced?.hasMore
          ? "success"
          : "partial";

      const summary: CloudConnectionReadSummary = {
        status,
        accounts: read.accounts,
        resourceCount: held.resourceCount,
        resourceTypes: held.resourceTypes,
        regions: held.regions,
        newResources:
          synced.newResources + (inventory.synced?.newResources || 0),
        archivedResources:
          synced.archivedResources + (inventory.synced?.archivedResources || 0),
        pointsWritten: Math.max(
          0,
          read.pointsWritten - pointsLeftToStreams - pointsLeftToCollectors,
        ),
        changesRecorded: changes.recorded,
        requestCount: read.requestCount,
        warnings: warnings.slice(0, 10),
        durationMs: Date.now() - startedAt,
        finishedAt: new Date().toISOString(),
      };

      await CloudConnectionPullRunner.record(connection.id!, {
        lastPulledAt: now,
        lastSuccessfulPullAt: now,
        lastError: null,
        lastPullResult: summary as unknown as JSONObject,
        pullState: state as unknown as JSONObject,
        nextPullAt: CloudConnectionPullRunner.nextPullAt({
          now,
          intervalInMinutes: interval,
          outcome: status,
        }),
      });

      return { status, result: summary as unknown as JSONObject };
    } catch (error) {
      const failure: LlmProviderError = LlmProviderError.from({
        error,
        step: "read",
        providerTitle: definition.title,
        secretValues: settings ? getCloudSecretValues(settings) : [],
      });

      // What the connection held before stays on the list; the status says it failed.
      const summary: CloudConnectionReadSummary = {
        status: "failed",
        accounts: previous?.accounts || [],
        resourceCount: previous?.resourceCount || 0,
        resourceTypes: previous?.resourceTypes || [],
        regions: previous?.regions || [],
        newResources: 0,
        archivedResources: 0,
        pointsWritten: 0,
        changesRecorded: 0,
        requestCount: 0,
        warnings: [],
        failureKind: failure.kind,
        durationMs: Date.now() - startedAt,
        finishedAt: new Date().toISOString(),
      };

      await CloudConnectionPullRunner.record(connection.id!, {
        lastPulledAt: now,
        lastError: failure.message,
        lastPullResult: summary as unknown as JSONObject,
        nextPullAt: CloudConnectionPullRunner.nextPullAt({
          now,
          intervalInMinutes: interval,
          outcome: "failed",
          failureKind: failure.kind,
        }),
      });

      return {
        status: "failed",
        result: summary as unknown as JSONObject,
        error: failure.message,
      };
    }
  }

  // The bookkeeping write: guarded, so a failure to record never escapes.
  private static async record(
    connectionId: ObjectID,
    data: {
      lastPulledAt?: Date | undefined;
      lastSuccessfulPullAt?: Date | undefined;
      lastError?: string | null | undefined;
      lastPullResult?: JSONObject | undefined;
      pullState?: JSONObject | undefined;
      nextPullAt?: Date | undefined;
    },
  ): Promise<void> {
    try {
      await CloudConnectionService.updateOneById({
        id: connectionId,
        // JSON columns make the typed partial too deep for TypeScript.
        data: data as never,
        props: { isRoot: true, ignoreHooks: true },
      });
    } catch (error) {
      logger.error(
        `Cloud connection ${connectionId.toString()}: the read's outcome could not be recorded: ${
          error instanceof Error ? error.message : String(error)
        }`,
      );
    }
  }
}
