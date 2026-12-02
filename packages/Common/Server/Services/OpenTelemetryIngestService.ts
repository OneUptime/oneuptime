import OneUptimeDate from "../../Types/Date";
import { JSONArray, JSONObject } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import Metric, {
  AggregationTemporality,
} from "../../Models/AnalyticsModels/Metric";
import Project from "../../Models/DatabaseModels/Project";
import Service from "../../Models/DatabaseModels/Service";
import ProjectService from "../../Server/Services/ProjectService";
import ServiceService from "../../Server/Services/ServiceService";
import LabelService from "../../Server/Services/LabelService";
import { DEFAULT_RETENTION_IN_DAYS } from "../../Models/DatabaseModels/TelemetryUsageBilling";
import TelemetryUtil from "../../Server/Utils/Telemetry/Telemetry";
import { extractOneuptimeLabelNames } from "../Utils/Telemetry/OneuptimeLabel";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import SortOrder from "../../Types/BaseDatabase/SortOrder";
import QueryHelper from "../Types/Database/QueryHelper";
import logger from "../Utils/Logger";
import TelemetryRetentionConfig from "../../Types/Telemetry/TelemetryRetentionConfig";
import {
  EffectiveTelemetryRetentionMaximum,
  TelemetryRetentionServerLimits,
  clampTelemetryRetentionConfig,
  clampTelemetryRetentionDays,
  readTelemetryRetentionLimitDays,
  resolveEffectiveTelemetryRetentionMaximum,
} from "../../Types/Telemetry/TelemetryRetentionLimits";
import TelemetryRetentionLimits from "../Utils/Telemetry/TelemetryRetentionLimits";
import ServiceType from "../../Types/Telemetry/ServiceType";
import Host from "../../Models/DatabaseModels/Host";
import DockerHost from "../../Models/DatabaseModels/DockerHost";
import PodmanHost from "../../Models/DatabaseModels/PodmanHost";
import KubernetesCluster from "../../Models/DatabaseModels/KubernetesCluster";
import ProxmoxCluster from "../../Models/DatabaseModels/ProxmoxCluster";
import OpenStackCloud from "../../Models/DatabaseModels/OpenStackCloud";
import VMwareVCenter from "../../Models/DatabaseModels/VMwareVCenter";
import XcpNgPool from "../../Models/DatabaseModels/XcpNgPool";
import CephCluster from "../../Models/DatabaseModels/CephCluster";
import StorageArray from "../../Models/DatabaseModels/StorageArray";
import DatabaseServer from "../../Models/DatabaseModels/DatabaseServer";
import DockerSwarmCluster from "../../Models/DatabaseModels/DockerSwarmCluster";
import ServerlessFunction from "../../Models/DatabaseModels/ServerlessFunction";
import CloudResource from "../../Models/DatabaseModels/CloudResource";
import RumApplication from "../../Models/DatabaseModels/RumApplication";
import IoTFleet from "../../Models/DatabaseModels/IoTFleet";
import HostService from "./HostService";
import DockerHostService from "./DockerHostService";
import PodmanHostService from "./PodmanHostService";
import KubernetesClusterService from "./KubernetesClusterService";
import ProxmoxClusterService from "./ProxmoxClusterService";
import OpenStackCloudService from "./OpenStackCloudService";
import VMwareVCenterService from "./VMwareVCenterService";
import XcpNgPoolService from "./XcpNgPoolService";
import CephClusterService from "./CephClusterService";
import StorageArrayService from "./StorageArrayService";
import DatabaseServerService from "./DatabaseServerService";
import DockerSwarmClusterService from "./DockerSwarmClusterService";
import ServerlessFunctionService from "./ServerlessFunctionService";
import CloudResourceService from "./CloudResourceService";
import RumApplicationService from "./RumApplicationService";
import IoTFleetService from "./IoTFleetService";
import EnterpriseEdition from "../Enterprise/EnterpriseEdition";
import EnterpriseFeature from "../Enterprise/EnterpriseFeature";
import GlobalCache from "../Infrastructure/GlobalCache";
import InMemoryTTLCache from "../Infrastructure/InMemoryTTLCache";
import InProcessMemo from "../Utils/InProcessMemo";
import DiscoveredResourceIdCache from "../Utils/Telemetry/DiscoveredResourceIdCache";
import ColumnLength from "../../Types/Database/ColumnLength";
import EntityType from "../../Types/Telemetry/EntityType";
import { ExtractedEntity } from "../Utils/Telemetry/TelemetryEntity";
import { reconcileEntityRegistryThrottled } from "../Utils/Telemetry/EntityRegistry";
import {
  keyForService,
  canonicalizeEntityValue,
} from "../../Utils/Telemetry/EntityKey";

export enum OtelAggregationTemporality {
  Cumulative = "AGGREGATION_TEMPORALITY_CUMULATIVE",
  Delta = "AGGREGATION_TEMPORALITY_DELTA",
}

/*
 * Per-type scalar entity-key columns stamped on every analytics signal
 * row (Log, Span, Metric, ExceptionInstance, Profile, ProfileSample —
 * the storage side declares each as String DEFAULT ''). '' means "that
 * entity type is absent from this batch's resource". Unlike the
 * `entityKeys` Array(String) membership column these are scalar, so a
 * per-type filter (`hostEntityKey = :key`) or rollup key skips the
 * has() array scan.
 */
export interface ScalarEntityKeys {
  serviceEntityKey: string;
  hostEntityKey: string;
  k8sPodEntityKey: string;
  k8sNodeEntityKey: string;
  k8sClusterEntityKey: string;
  containerEntityKey: string;
}

const EMPTY_SCALAR_ENTITY_KEYS: Readonly<ScalarEntityKeys> = Object.freeze({
  serviceEntityKey: "",
  hostEntityKey: "",
  k8sPodEntityKey: "",
  k8sNodeEntityKey: "",
  k8sClusterEntityKey: "",
  containerEntityKey: "",
});

export function emptyScalarEntityKeys(): ScalarEntityKeys {
  return {
    serviceEntityKey: "",
    hostEntityKey: "",
    k8sPodEntityKey: "",
    k8sNodeEntityKey: "",
    k8sClusterEntityKey: "",
    containerEntityKey: "",
  };
}

/**
 * The six scalar entity-key columns for a signal row, defaulting every
 * field to '' when the metadata carries no scalar map (e.g. a resolver
 * path that never saw resource attributes). Spread the result into the
 * row object so every signal row always carries all six columns.
 */
export function getScalarEntityKeyColumns(
  metadata: TelemetryServiceMetadata | null | undefined,
): ScalarEntityKeys {
  return (
    metadata?.scalarEntityKeys ?? (EMPTY_SCALAR_ENTITY_KEYS as ScalarEntityKeys)
  );
}

export interface TelemetryServiceMetadata {
  serviceName: string;
  primaryEntityId: ObjectID;
  /*
   * Discriminator stamped on every analytics row so the read side
   * knows which Postgres table the `primaryEntityId` actually points at
   * (real Service, Host, DockerHost, KubernetesCluster, Monitor, …).
   * Defaults to OpenTelemetry for legacy ingest paths that go through
   * `telemetryServiceFromName`.
   */
  primaryEntityType: ServiceType;
  /*
   * Stable keys of every OpenTelemetry entity (service, host, k8s.pod,
   * container, ...) derived from this batch's resource attributes — the
   * membership set stamped into each row's `entityKeys` column. A
   * superset that includes the primary entity's key for OTel-resource
   * entity types (service / host / k8s.*). Populated with the full
   * extracted set by `OtelIngestBaseService.resolveTelemetryResource`;
   * lower-fidelity name-only sources (syslog / fluent) that resolve
   * metadata directly via `telemetryServiceFromName` get the single
   * service key.
   */
  entityKeys?: Array<string> | undefined;
  /*
   * Scalar per-type companion of `entityKeys` (see ScalarEntityKeys).
   * Populated from the same single extraction in
   * `OtelIngestBaseService.resolveTelemetryResource`; name-only sources
   * (syslog / fluent) get just their service key with '' for the rest.
   */
  scalarEntityKeys?: ScalarEntityKeys | undefined;
  dataRententionInDays: number;
  serviceRetentionConfig: TelemetryRetentionConfig | null;
  serviceRetentionInDays: number | null;
  projectRetentionConfig: TelemetryRetentionConfig | null;
  projectRetentionInDays: number;
}

interface ProjectRetentionContext {
  projectRetentionConfig: TelemetryRetentionConfig | null;
  projectRetentionInDays: number;
  projectMaxRetentionOverrideInDays: number | null;
}

/*
 * Per-process memo holding the project's telemetry retention
 * context for the duration of the cache TTL. The L2 GlobalCache
 * (Redis, shared across workers) is the source of truth for
 * cross-process freshness; this L1 in-process Map exists so the
 * dozens of getProjectRetentionContext calls per worker batch
 * (one per resource span -> Service/Host/DockerHost/Kubernetes
 * resolution) collapse to zero network round-trips after the
 * first one warms it. Both layers TTL out together.
 */
const PROJECT_RETENTION_CACHE_NAMESPACE: string = "project-retention-context";
/*
 * 5-minute TTL is long enough that steady-state ingest sees ~100%
 * cache hits and short enough that an admin retention change in
 * the UI propagates without us having to wire up cross-process
 * invalidation (which would need pub/sub — GlobalCache has no
 * delete primitive today). Admins changing retention should
 * expect up to 5 minutes of lag before new rows pick up the new
 * config; existing rows keep whatever retentionDate they were
 * stamped with at ingest time and aren't affected either way.
 */
const PROJECT_RETENTION_CACHE_TTL_SECONDS: number = 5 * 60;
const PROJECT_RETENTION_CACHE_TTL_MS: number =
  PROJECT_RETENTION_CACHE_TTL_SECONDS * 1000;
const PROJECT_RETENTION_CACHE_MAX_ENTRIES: number = 10_000;
const projectRetentionInProcessCache: InMemoryTTLCache<ProjectRetentionContext> =
  new InMemoryTTLCache<ProjectRetentionContext>(
    PROJECT_RETENTION_CACHE_MAX_ENTRIES,
  );

/*
 * Everything `findOrCreateTelemetryService` needs from the Service row. Cached
 * instead of the model itself so the payload is a flat, JSON-round-trippable
 * shape with no TypeORM entity semantics riding along.
 */
interface ServiceResolution {
  serviceId: string;
  retainTelemetryDataForDays: number | null;
  telemetryRetentionConfig: TelemetryRetentionConfig | null;
}

/*
 * Per-process memo for `service.name` -> Service resolution, backed by the same
 * L1-Map + L2-Redis pair as the project retention context above.
 *
 * This is the hot read on the whole ingest path and it was the one ungated
 * operation in the function. `resolveTelemetryResource` calls it once per OTLP
 * *resource*, not per request — the shipped host-metrics collector config
 * produces hundreds per batch — and again for every signal type a collector
 * exports, from every ingest pod. The per-batch `serviceDictionary` in the four
 * Otel*IngestService files cannot help: it is written AFTER this resolves and
 * never read before it.
 *
 * The uncached read was also the most expensive shape it could have been.
 * `QueryHelper.findWithSameText` emits `LOWER("Service"."name") = $2`, and the
 * live indexes on Service are all over the RAW name column
 * (IDX_80cd6d06b0ab8fbce9fea6d3bc on ("projectId","name")), so Postgres can use
 * only the `projectId` prefix as an index qual and must then heap-fetch and
 * filter every service in the project. Cost per call is O(services in project),
 * not O(log n). The matching expression index existed once —
 * `("projectId", LOWER("name")) WHERE "deletedAt" IS NULL` in migration
 * 1774559064921 — and was dropped as collateral damage by autogenerated
 * migration 1775735059360. Restoring it is a separate change; this cache is
 * what removes the calls in the first place.
 */
const SERVICE_RESOLUTION_CACHE_NAMESPACE: string = "service-resolution";

/*
 * Matches the project-retention TTL deliberately: the two are read together on
 * every resolution and there is no value in them expiring at different times.
 *
 * Staleness is bounded rather than invalidated, exactly as it is for project
 * retention. A retention change made in the UI takes up to this long to affect
 * newly ingested rows, and a service deleted in the UI keeps resolving for up
 * to this long — which stamps `primaryEntityId` values into ClickHouse that no
 * longer have a Postgres parent. Those rows are orphaned, not corrupt (the
 * analytics side has no FK to Service) and they age out via retention; this is
 * the same trade-off the dedupe migration already documents for its own
 * ClickHouse rows. Cross-process invalidation would need pub/sub, which
 * GlobalCache has no primitive for.
 */
const SERVICE_RESOLUTION_CACHE_TTL_SECONDS: number = 5 * 60;
const SERVICE_RESOLUTION_CACHE_TTL_MS: number =
  SERVICE_RESOLUTION_CACHE_TTL_SECONDS * 1000;
const SERVICE_RESOLUTION_CACHE_MAX_ENTRIES: number = 20_000;
const serviceResolutionInProcessCache: InMemoryTTLCache<ServiceResolution> =
  new InMemoryTTLCache<ServiceResolution>(SERVICE_RESOLUTION_CACHE_MAX_ENTRIES);

/*
 * A service deleted in this process is forgotten here at once - its Redis
 * entry with it (DiscoveredResourceIdCache) - so the next batch that names
 * it finds no row and creates it again, instead of stamping the deleted id.
 * Another process keeps its entry for at most the TTL above.
 */
DiscoveredResourceIdCache.registerLocalLayer(
  "Service",
  (entry: { projectId: string; identity: string }): void => {
    serviceResolutionInProcessCache.delete(
      DiscoveredResourceIdCache.keyFor(entry.projectId, entry.identity),
    );
  },
);

/*
 * Per-resource retention overrides for non-Service telemetry (Host,
 * DockerHost, KubernetesCluster, …), as read by `getResourceRetention`.
 */
interface ResourceRetention {
  retainTelemetryDataForDays: number | null;
  telemetryRetentionConfig: TelemetryRetentionConfig | null;
  /*
   * The project the resource is in, or null when there is no such resource.
   * Ingest resolves resources in the batch's own project and does not read
   * it; a row created through the API names its resource itself, and only
   * one of its own project gives it a retention (getRetentionForCreatedRow).
   */
  projectId: ObjectID | null;
}

// A resource with no retention of its own: its rows get the project's.
function noResourceRetention(): ResourceRetention {
  return {
    retainTelemetryDataForDays: null,
    telemetryRetentionConfig: null,
    projectId: null,
  };
}

/*
 * The retention a row is stamped with, as resolveTelemetryRetentionInDays
 * reads it: the resource's own overrides, then the project's.
 */
export type TelemetryRetention = Pick<
  TelemetryServiceMetadata,
  | "dataRententionInDays"
  | "serviceRetentionConfig"
  | "serviceRetentionInDays"
  | "projectRetentionConfig"
  | "projectRetentionInDays"
>;

/*
 * Per-process memo for `(entityType, entityId) -> retention override`,
 * mirroring the service-resolution memo above but with no Redis layer —
 * the lookup underneath is a single-row findOneById by primary key, so the
 * only cost worth removing is the per-resource-block Postgres round trip,
 * and a Redis GET would cost the same round trip it saves.
 *
 * This memo is what actually removes those round trips. The signal
 * services' per-batch `serviceDictionary` cannot: all three populate it
 * AFTER `resolveTelemetryResource` returns and never consult it before
 * calling in, so every resource block of every batch reached this lookup
 * uncached — for hostmetrics payloads that is one Postgres SELECT per
 * ResourceMetrics entry per job, fleet-wide.
 *
 * Staleness: a user editing a resource's retention settings is picked up
 * within the 60-second TTL, which is acceptable — retention is applied at
 * row-stamp time, so a minute of new rows carrying the previous retention
 * matches the lag the project-retention cache above already accepts (and
 * that one tolerates five minutes). Bounded at 10k entries because entity
 * ids arrive from collector-controlled payloads.
 */
const RESOURCE_RETENTION_MEMO_TTL_IN_MS: number = 60 * 1000;
const RESOURCE_RETENTION_MEMO_MAX_ENTRIES: number = 10_000;
const resourceRetentionInProcessMemo: InProcessMemo<ResourceRetention> =
  new InProcessMemo<ResourceRetention>({
    ttlInMs: RESOURCE_RETENTION_MEMO_TTL_IN_MS,
    maxEntries: RESOURCE_RETENTION_MEMO_MAX_ENTRIES,
  });

export default class OTelIngestService {
  /*
   * Read a single string-valued OTel resource attribute out of the raw
   * OTLP attribute array (shape: [{ key, value: { stringValue } }]).
   * Mirrors OtelIngestBaseService.getStringAttribute — duplicated here
   * because that one is on the ingest-side base class and this read path
   * (Service resolution) lives in Common.
   */
  private static getResourceStringAttribute(
    attributes: JSONArray,
    key: string,
  ): string | null {
    for (const attribute of attributes) {
      if (
        attribute["key"] === key &&
        attribute["value"] &&
        (attribute["value"] as JSONObject)["stringValue"]
      ) {
        const value: unknown = (attribute["value"] as JSONObject)[
          "stringValue"
        ];
        if (typeof value === "string" && value.trim()) {
          return value.trim();
        }
      }
    }
    return null;
  }

  /*
   * Truncate to the Service column width (ColumnLength.ShortText) so a
   * pathological over-long resource attribute can't fail the UPDATE — a
   * throw there would leave the throttle fingerprint cached and freeze
   * lastSeenAt refreshes for the rest of the throttle window.
   */
  private static clampServiceMetadataValue(
    value: string | null | undefined,
  ): string | undefined {
    if (!value) {
      return undefined;
    }
    return value.slice(0, ColumnLength.ShortText);
  }

  /*
   * Build the metadata captured onto the Service row from OTel resource
   * attributes (service.version, deployment.environment, cloud.*, runtime.*).
   * Returns undefined when no resource attributes are available so the
   * caller falls back to a plain lastSeenAt touch.
   */
  private static buildServiceMetadataFromAttributes(
    attributes: JSONArray | undefined,
  ):
    | {
        serviceVersion?: string | undefined;
        deploymentEnvironment?: string | undefined;
        serviceNamespace?: string | undefined;
        runtimeName?: string | undefined;
        runtimeVersion?: string | undefined;
        telemetrySdkLanguage?: string | undefined;
        cloudProvider?: string | undefined;
        cloudPlatform?: string | undefined;
        cloudRegion?: string | undefined;
        cloudAccountId?: string | undefined;
      }
    | undefined {
    if (!attributes) {
      return undefined;
    }
    return {
      serviceVersion: this.clampServiceMetadataValue(
        this.getResourceStringAttribute(attributes, "service.version"),
      ),
      deploymentEnvironment: this.clampServiceMetadataValue(
        this.getResourceStringAttribute(
          attributes,
          "deployment.environment.name",
        ) ||
          this.getResourceStringAttribute(attributes, "deployment.environment"),
      ),
      serviceNamespace: this.clampServiceMetadataValue(
        this.getResourceStringAttribute(attributes, "service.namespace"),
      ),
      runtimeName: this.clampServiceMetadataValue(
        this.getResourceStringAttribute(attributes, "process.runtime.name"),
      ),
      runtimeVersion: this.clampServiceMetadataValue(
        this.getResourceStringAttribute(attributes, "process.runtime.version"),
      ),
      telemetrySdkLanguage: this.clampServiceMetadataValue(
        this.getResourceStringAttribute(
          attributes,
          "telemetry.sdk.language",
        )?.toLowerCase(),
      ),
      cloudProvider: this.clampServiceMetadataValue(
        this.getResourceStringAttribute(attributes, "cloud.provider"),
      ),
      cloudPlatform: this.clampServiceMetadataValue(
        this.getResourceStringAttribute(attributes, "cloud.platform"),
      ),
      cloudRegion: this.clampServiceMetadataValue(
        this.getResourceStringAttribute(attributes, "cloud.region"),
      ),
      cloudAccountId: this.clampServiceMetadataValue(
        this.getResourceStringAttribute(attributes, "cloud.account.id"),
      ),
    };
  }

  public static async invalidateProjectRetentionCache(
    projectId: ObjectID,
  ): Promise<void> {
    const projectIdStr: string = projectId.toString();
    projectRetentionInProcessCache.delete(projectIdStr);

    try {
      await GlobalCache.deleteKey(
        PROJECT_RETENTION_CACHE_NAMESPACE,
        projectIdStr,
      );
    } catch (err) {
      logger.warn(
        `Project retention cache invalidation failed for project ${projectIdStr}: ${
          err instanceof Error ? err.message : String(err)
        }`,
      );
    }
  }

  /*
   * No span for an L1 hit: 99.6% of these calls in telemetry job traces,
   * each under 50 µs. A miss reads Valkey, then Postgres, in
   * loadProjectRetentionContext, which keeps this method's span name.
   */
  private static async getProjectRetentionContext(
    projectId: ObjectID,
  ): Promise<ProjectRetentionContext> {
    // L1: bounded in-process TTL cache. Zero network cost.
    const memoed: ProjectRetentionContext | undefined =
      projectRetentionInProcessCache.get(projectId.toString());
    if (memoed) {
      return memoed;
    }

    return await this.loadProjectRetentionContext(projectId);
  }

  @CaptureSpan({ name: "OTelIngestService.getProjectRetentionContext" })
  private static async loadProjectRetentionContext(
    projectId: ObjectID,
  ): Promise<ProjectRetentionContext> {
    const projectIdStr: string = projectId.toString();

    // L2: Redis. Single round-trip; shared across workers.
    try {
      const cached: JSONObject | null = await GlobalCache.getJSONObject(
        PROJECT_RETENTION_CACHE_NAMESPACE,
        projectIdStr,
      );
      if (cached) {
        const context: ProjectRetentionContext = {
          projectRetentionConfig:
            (cached[
              "projectRetentionConfig"
            ] as TelemetryRetentionConfig | null) ?? null,
          projectRetentionInDays:
            (cached["projectRetentionInDays"] as number) ||
            DEFAULT_RETENTION_IN_DAYS,
          projectMaxRetentionOverrideInDays: readTelemetryRetentionLimitDays(
            cached["projectMaxRetentionOverrideInDays"],
            { allowZero: true },
          ),
        };
        projectRetentionInProcessCache.set(
          projectIdStr,
          context,
          PROJECT_RETENTION_CACHE_TTL_MS,
        );
        return context;
      }
    } catch (err) {
      // Cache outage must never fail ingest. Fall through to Postgres.
      logger.warn(
        `Project retention cache read failed for project ${projectIdStr}; falling back to Postgres: ${
          err instanceof Error ? err.message : String(err)
        }`,
      );
    }

    // Cold path: hit Postgres and warm both caches.
    const project: Project | null = await ProjectService.findOneById({
      id: projectId,
      select: {
        defaultTelemetryRetentionInDays: true,
        telemetryRetentionConfig: true,
        maxTelemetryRetentionInDays: true,
      },
      props: {
        isRoot: true,
      },
    });

    const context: ProjectRetentionContext = {
      projectRetentionConfig: project?.telemetryRetentionConfig ?? null,
      projectRetentionInDays:
        project?.defaultTelemetryRetentionInDays || DEFAULT_RETENTION_IN_DAYS,
      projectMaxRetentionOverrideInDays: readTelemetryRetentionLimitDays(
        project?.maxTelemetryRetentionInDays,
        { allowZero: true },
      ),
    };

    projectRetentionInProcessCache.set(
      projectIdStr,
      context,
      PROJECT_RETENTION_CACHE_TTL_MS,
    );

    try {
      await GlobalCache.setJSON(
        PROJECT_RETENTION_CACHE_NAMESPACE,
        projectIdStr,
        {
          projectRetentionConfig: (context.projectRetentionConfig ??
            null) as unknown as JSONObject,
          projectRetentionInDays: context.projectRetentionInDays,
          projectMaxRetentionOverrideInDays:
            context.projectMaxRetentionOverrideInDays,
        },
        { expiresInSeconds: PROJECT_RETENTION_CACHE_TTL_SECONDS },
      );
    } catch (err) {
      // Best-effort warm. Don't fail the request.
      logger.warn(
        `Project retention cache write failed for project ${projectIdStr}: ${
          err instanceof Error ? err.message : String(err)
        }`,
      );
    }

    return context;
  }

  /*
   * Retention overrides - retention by telemetry type (project-wide and per
   * service or resource) and per-service or per-resource retention - are an
   * Enterprise feature (EnterpriseFeature.TelemetryRetention). While it is
   * not active (the Community Edition, or a self-hosted license that lapsed
   * or leaves it out) every row gets the project's default retention, and the
   * configured overrides are kept, unused, until it is active again.
   *
   * Asked each time metadata is built, not when the caches above are warmed,
   * so a license change takes effect on the next row without waiting for a
   * cache to expire. Every signal resolves its retention from this metadata
   * (resolveTelemetryRetentionInDays), so this is the one place to decide.
   */
  public static applyRetentionOverrideEdition(
    metadata: TelemetryServiceMetadata,
  ): TelemetryServiceMetadata {
    if (
      EnterpriseEdition.isFeatureActive(EnterpriseFeature.TelemetryRetention)
    ) {
      return metadata;
    }

    return {
      ...metadata,
      dataRententionInDays: metadata.projectRetentionInDays,
      serviceRetentionConfig: null,
      serviceRetentionInDays: null,
      projectRetentionConfig: null,
    };
  }

  /*
   * Non-destructively clamps resolved retention metadata against the project's
   * effective maximum telemetry retention (server-wide cap with optional
   * per-project override, issue #11838). Saved project and resource settings
   * are untouched, so lifting the cap restores them for new rows.
   */
  public static async applyTelemetryRetentionCap(
    metadata: TelemetryServiceMetadata,
    options: {
      projectMaxOverrideInDays: number | null;
      isFresh?: boolean | undefined;
    },
  ): Promise<TelemetryServiceMetadata> {
    const serverLimits: TelemetryRetentionServerLimits =
      await TelemetryRetentionLimits.getServerLimits({
        fresh: options.isFresh,
      });
    const effective: EffectiveTelemetryRetentionMaximum =
      resolveEffectiveTelemetryRetentionMaximum({
        serverMaxInDays: serverLimits.maxInDays,
        projectMaxOverrideInDays: options.projectMaxOverrideInDays,
      });

    if (effective.maxInDays === null) {
      return metadata;
    }

    return {
      ...metadata,
      dataRententionInDays: clampTelemetryRetentionDays(
        metadata.dataRententionInDays,
        effective.maxInDays,
      ),
      projectRetentionInDays: clampTelemetryRetentionDays(
        metadata.projectRetentionInDays,
        effective.maxInDays,
      ),
      serviceRetentionInDays:
        metadata.serviceRetentionInDays !== null
          ? clampTelemetryRetentionDays(
              metadata.serviceRetentionInDays,
              effective.maxInDays,
            )
          : null,
      projectRetentionConfig: clampTelemetryRetentionConfig(
        metadata.projectRetentionConfig,
        effective.maxInDays,
      ),
      serviceRetentionConfig: clampTelemetryRetentionConfig(
        metadata.serviceRetentionConfig,
        effective.maxInDays,
      ),
    };
  }

  @CaptureSpan()
  public static async telemetryServiceFromName(data: {
    serviceName: string;
    projectId: ObjectID;
    resourceAttributes?: JSONArray | undefined;
  }): Promise<TelemetryServiceMetadata> {
    const result: TelemetryServiceMetadata =
      await this.findOrCreateTelemetryService({
        serviceName: data.serviceName,
        projectId: data.projectId,
      });

    /*
     * Name-only sources (syslog / fluent) never go through
     * `resolveTelemetryResource`, so its extractor never registers this
     * service. Reconcile the single Service entity here, under the same
     * fence/throttle machinery. OTLP batches (resourceAttributes present)
     * reconcile their full entity set — including the service.namespace
     * identity this name-only path cannot see — in
     * `resolveTelemetryResource` instead. Fire-and-forget: all errors are
     * swallowed inside, so the registry can never break ingest.
     */
    if (!data.resourceAttributes) {
      const serviceEntity: ExtractedEntity = {
        entityType: EntityType.Service,
        entityKey: keyForService(data.projectId.toString(), data.serviceName),
        identifyingAttributes: {
          "service.name": canonicalizeEntityValue(data.serviceName),
        },
      };
      void reconcileEntityRegistryThrottled({
        projectId: data.projectId,
        entities: [serviceEntity],
      });
    }

    /*
     * Touch `lastSeenAt` on the service. Throttled per-service inside
     * ServiceService.updateLastSeen so the steady-state firehose costs
     * one in-memory cache lookup per batch.
     */
    try {
      await ServiceService.updateLastSeen(
        result.primaryEntityId,
        this.buildServiceMetadataFromAttributes(data.resourceAttributes),
      );
    } catch (err) {
      logger.warn(
        `telemetryServiceFromName lastSeen update failed for "${data.serviceName}": ${
          err instanceof Error ? err.message : String(err)
        }`,
      );
    }

    /*
     * Promote `oneuptime.label.<dim>=<val>` resource attributes into
     * project labels and attach them to the discovered service. The
     * attach is throttled per-service so steady-state ingest with
     * unchanged labels costs one in-memory cache lookup.
     */
    if (data.resourceAttributes) {
      try {
        const labelNames: Array<string> = extractOneuptimeLabelNames(
          data.resourceAttributes,
        );
        if (labelNames.length > 0) {
          const labelIds: Array<ObjectID> =
            await LabelService.findOrCreateLabelsByNames({
              projectId: data.projectId,
              labelNames,
            });
          if (labelIds.length > 0) {
            await ServiceService.attachLabels({
              serviceId: result.primaryEntityId,
              labelIds,
            });
          }
        }
      } catch (err) {
        logger.warn(
          `telemetryServiceFromName label promotion failed for "${data.serviceName}": ${
            err instanceof Error ? err.message : String(err)
          }`,
        );
      }
    }

    return result;
  }

  /*
   * Normalises exactly as `QueryHelper.findWithSameText` does
   * (`toLowerCase().trim()`). This has to stay in lockstep with that helper:
   * if the key kept casing or surrounding whitespace that the SQL predicate
   * folds away, two spellings of one `service.name` would occupy two cache
   * entries pointing at the same row, and a batch could miss the entry the
   * previous batch just wrote.
   */
  private static getServiceResolutionCacheKey(
    projectId: ObjectID,
    serviceName: string,
  ): string {
    return `${projectId.toString()}:${serviceName.toLowerCase().trim()}`;
  }

  private static async getCachedServiceResolution(
    cacheKey: string,
  ): Promise<ServiceResolution | null> {
    // L1: bounded in-process TTL cache. Zero network cost.
    const memoed: ServiceResolution | undefined =
      serviceResolutionInProcessCache.get(cacheKey);
    if (memoed) {
      return memoed;
    }

    // L2: Redis. Single round-trip; shared across workers.
    try {
      const cached: JSONObject | null = await GlobalCache.getJSONObject(
        SERVICE_RESOLUTION_CACHE_NAMESPACE,
        cacheKey,
      );

      /*
       * `serviceId` is the load-bearing field — a cached entry without one
       * cannot produce a `primaryEntityId`, so treat it as a miss and let the
       * caller re-resolve rather than stamping rows with a broken id.
       */
      if (cached && cached["serviceId"]) {
        const resolution: ServiceResolution = {
          serviceId: String(cached["serviceId"]),
          retainTelemetryDataForDays:
            (cached["retainTelemetryDataForDays"] as number | null) ?? null,
          telemetryRetentionConfig:
            (cached[
              "telemetryRetentionConfig"
            ] as TelemetryRetentionConfig | null) ?? null,
        };

        serviceResolutionInProcessCache.set(
          cacheKey,
          resolution,
          SERVICE_RESOLUTION_CACHE_TTL_MS,
        );

        return resolution;
      }
    } catch (err) {
      // Cache outage must never fail ingest. Fall through to Postgres.
      logger.warn(
        `Service resolution cache read failed for "${cacheKey}"; falling back to Postgres: ${
          err instanceof Error ? err.message : String(err)
        }`,
      );
    }

    return null;
  }

  private static async cacheServiceResolution(
    cacheKey: string,
    resolution: ServiceResolution,
  ): Promise<void> {
    serviceResolutionInProcessCache.set(
      cacheKey,
      resolution,
      SERVICE_RESOLUTION_CACHE_TTL_MS,
    );

    try {
      await GlobalCache.setJSON(
        SERVICE_RESOLUTION_CACHE_NAMESPACE,
        cacheKey,
        {
          serviceId: resolution.serviceId,
          retainTelemetryDataForDays: resolution.retainTelemetryDataForDays,
          telemetryRetentionConfig: (resolution.telemetryRetentionConfig ??
            null) as unknown as JSONObject,
        },
        { expiresInSeconds: SERVICE_RESOLUTION_CACHE_TTL_SECONDS },
      );
    } catch (err) {
      // Best-effort warm. Don't fail the request.
      logger.warn(
        `Service resolution cache write failed for "${cacheKey}": ${
          err instanceof Error ? err.message : String(err)
        }`,
      );
    }
  }

  private static toServiceResolution(service: Service): ServiceResolution {
    return {
      serviceId: service.id!.toString(),
      retainTelemetryDataForDays: service.retainTelemetryDataForDays ?? null,
      telemetryRetentionConfig: service.telemetryRetentionConfig ?? null,
    };
  }

  private static async findServiceByTelemetryName(data: {
    serviceName: string;
    projectId: ObjectID;
  }): Promise<Service | null> {
    /*
     * Match by the dedicated `telemetryServiceName` column first (#11677) so
     * renaming a service's human Display Name never breaks OTel ingestion or
     * spawns a duplicate service. Fall back to legacy rows whose
     * `telemetryServiceName` is still NULL by matching `name`.
     */
    const byTelemetryName: Service | null = await ServiceService.findOneBy({
      query: {
        projectId: data.projectId,
        telemetryServiceName: QueryHelper.findWithSameText(data.serviceName),
      },
      select: {
        _id: true,
        retainTelemetryDataForDays: true,
        telemetryRetentionConfig: true,
      },
      sort: {
        createdAt: SortOrder.Ascending,
      },
      props: {
        isRoot: true,
      },
    });

    if (byTelemetryName) {
      return byTelemetryName;
    }

    return await ServiceService.findOneBy({
      query: {
        projectId: data.projectId,
        telemetryServiceName: QueryHelper.isNull(),
        name: QueryHelper.findWithSameText(data.serviceName),
      },
      select: {
        _id: true,
        retainTelemetryDataForDays: true,
        telemetryRetentionConfig: true,
      },
      sort: {
        createdAt: SortOrder.Ascending,
      },
      props: {
        isRoot: true,
      },
    });
  }

  @CaptureSpan()
  private static async findOrCreateTelemetryService(data: {
    serviceName: string;
    projectId: ObjectID;
  }): Promise<TelemetryServiceMetadata> {
    /*
     * Sort by createdAt ASC for deterministic resolution if the
     * DB ever ends up with duplicates (defense in depth — the
     * unique index on (projectId, name) added in
     * DedupeServicesAndAddUniqueIndex1778100000000 prevents new
     * ones from forming, and converts concurrent first-contact
     * inserts into unique-violation errors that the catch block
     * below resolves to the winning row).
     */
    /*
     * Case-insensitive lookup (findWithSameText) to match the unique
     * guard's comparison — otherwise a service.name that drifts only in
     * case or surrounding whitespace misses here, gets rejected on create
     * ("Service with the same name already exists"), and wedges ingest.
     * Stored casing is preserved: service-detail pages key telemetry by the
     * stable primaryEntityId, and the name is user-facing.
     */
    const resolutionCacheKey: string = this.getServiceResolutionCacheKey(
      data.projectId,
      data.serviceName,
    );

    let resolution: ServiceResolution | null =
      await this.getCachedServiceResolution(resolutionCacheKey);

    if (!resolution) {
      const service: Service | null = await this.findServiceByTelemetryName({
        serviceName: data.serviceName,
        projectId: data.projectId,
      });

      if (service) {
        resolution = this.toServiceResolution(service);
        await this.cacheServiceResolution(resolutionCacheKey, resolution);
      }
    }

    const projectContext: ProjectRetentionContext =
      await this.getProjectRetentionContext(data.projectId);

    /*
     * The service's own membership key (pure hash, no DB round trip), so
     * name-only sources (syslog / fluent) stamp a queryable `entityKeys`
     * instead of []. The OTLP path overwrites this with the full extracted
     * entity set in `resolveTelemetryResource`.
     */
    const serviceEntityKey: string = keyForService(
      data.projectId.toString(),
      data.serviceName,
    );

    const buildMetadata: (
      resolved: ServiceResolution,
    ) => Promise<TelemetryServiceMetadata> = async (
      resolved: ServiceResolution,
    ): Promise<TelemetryServiceMetadata> => {
      const serviceLevelRetention: number | null =
        resolved.retainTelemetryDataForDays ?? null;
      return await this.applyTelemetryRetentionCap(
        this.applyRetentionOverrideEdition({
          serviceName: data.serviceName,
          primaryEntityId: new ObjectID(resolved.serviceId),
          primaryEntityType: ServiceType.OpenTelemetry,
          entityKeys: [serviceEntityKey],
          /*
           * Name-only sources can only ever see the service entity; the
           * OTLP path overwrites this with the full per-type map in
           * `resolveTelemetryResource`.
           */
          scalarEntityKeys: {
            ...emptyScalarEntityKeys(),
            serviceEntityKey: serviceEntityKey,
          },
          dataRententionInDays:
            serviceLevelRetention || projectContext.projectRetentionInDays,
          serviceRetentionConfig: resolved.telemetryRetentionConfig ?? null,
          serviceRetentionInDays: serviceLevelRetention,
          projectRetentionConfig: projectContext.projectRetentionConfig,
          projectRetentionInDays: projectContext.projectRetentionInDays,
        }),
        {
          projectMaxOverrideInDays:
            projectContext.projectMaxRetentionOverrideInDays,
        },
      );
    };

    if (!resolution) {
      try {
        const newService: Service = new Service();
        newService.projectId = data.projectId;
        newService.name = data.serviceName;
        newService.telemetryServiceName = data.serviceName;
        newService.description = data.serviceName;

        const createdService: Service = await ServiceService.create({
          data: newService,
          props: {
            isRoot: true,
          },
        });

        const createdResolution: ServiceResolution =
          this.toServiceResolution(createdService);
        await this.cacheServiceResolution(
          resolutionCacheKey,
          createdResolution,
        );

        return await buildMetadata(createdResolution);
      } catch {
        /*
         * Race condition: another request created the service concurrently.
         * Re-fetch the existing service (oldest wins, see sort above).
         *
         * This refetch emits SQL byte-identical to the lookup above, so it is
         * indistinguishable from it in pg_stat_activity — caching the result
         * here matters as much as caching it there. A first-contact stampede
         * on a brand-new service.name is exactly when this branch runs hot.
         */
        const existingService: Service | null =
          await this.findServiceByTelemetryName({
            serviceName: data.serviceName,
            projectId: data.projectId,
          });

        if (existingService) {
          const existingResolution: ServiceResolution =
            this.toServiceResolution(existingService);
          await this.cacheServiceResolution(
            resolutionCacheKey,
            existingResolution,
          );

          return await buildMetadata(existingResolution);
        }

        throw new Error(
          "Failed to create or find service: " + data.serviceName,
        );
      }
    }

    return await buildMetadata(resolution);
  }

  /*
   * Builds a TelemetryServiceMetadata for a non-Service resource —
   * Host, DockerHost, KubernetesCluster, Monitor. These resources
   * own telemetry directly via their own Postgres id (stamped into
   * the analytics row's `primaryEntityId` column) and do not have a paired
   * Service row. Per-resource retention overrides (when set on the
   * Host / DockerHost / KubernetesCluster row) are honoured here so
   * the resource owner can keep host telemetry longer/shorter than
   * the project default. Monitor / unknown resource types fall back
   * to the project retention.
   *
   * No span of its own: its only I/O is the two lookups', each traced when
   * it misses its memo.
   */
  public static async buildResourceMetadataForNonService(data: {
    serviceName: string;
    resourceId: ObjectID;
    primaryEntityType: ServiceType;
    projectId: ObjectID;
  }): Promise<TelemetryServiceMetadata> {
    const projectContext: ProjectRetentionContext =
      await this.getProjectRetentionContext(data.projectId);

    const resourceRetention: ResourceRetention =
      await this.getResourceRetention(data.resourceId, data.primaryEntityType);

    return await this.applyTelemetryRetentionCap(
      this.applyRetentionOverrideEdition({
        serviceName: data.serviceName,
        primaryEntityId: data.resourceId,
        primaryEntityType: data.primaryEntityType,
        dataRententionInDays:
          resourceRetention.retainTelemetryDataForDays ||
          projectContext.projectRetentionInDays,
        serviceRetentionConfig: resourceRetention.telemetryRetentionConfig,
        serviceRetentionInDays: resourceRetention.retainTelemetryDataForDays,
        projectRetentionConfig: projectContext.projectRetentionConfig,
        projectRetentionInDays: projectContext.projectRetentionInDays,
      }),
      {
        projectMaxOverrideInDays:
          projectContext.projectMaxRetentionOverrideInDays,
      },
    );
  }

  /*
   * The project's own retention, as a row with no resource retention of its
   * own is stamped with it: its default, and its retention by telemetry type
   * while the Enterprise feature is active (applyRetentionOverrideEdition).
   *
   * From the caches ingest reads (up to five minutes old, as ingest's are),
   * or, with `isFresh`, from Postgres now: for a page that shows a
   * retention just changed.
   */
  public static async getProjectRetention(
    projectId: ObjectID,
    options: { isFresh?: boolean } = {},
  ): Promise<TelemetryRetention> {
    let projectContext: ProjectRetentionContext;

    if (options.isFresh) {
      const project: Project | null = await ProjectService.findOneById({
        id: projectId,
        select: {
          defaultTelemetryRetentionInDays: true,
          telemetryRetentionConfig: true,
          maxTelemetryRetentionInDays: true,
        },
        props: {
          isRoot: true,
        },
      });

      projectContext = {
        projectRetentionConfig: project?.telemetryRetentionConfig ?? null,
        projectRetentionInDays:
          project?.defaultTelemetryRetentionInDays || DEFAULT_RETENTION_IN_DAYS,
        projectMaxRetentionOverrideInDays: readTelemetryRetentionLimitDays(
          project?.maxTelemetryRetentionInDays,
          { allowZero: true },
        ),
      };
    } else {
      projectContext = await this.getProjectRetentionContext(projectId);
    }

    return await this.applyTelemetryRetentionCap(
      this.applyRetentionOverrideEdition({
        serviceName: "",
        primaryEntityId: projectId,
        primaryEntityType: ServiceType.OpenTelemetry,
        dataRententionInDays: projectContext.projectRetentionInDays,
        serviceRetentionConfig: null,
        serviceRetentionInDays: null,
        projectRetentionConfig: projectContext.projectRetentionConfig,
        projectRetentionInDays: projectContext.projectRetentionInDays,
      }),
      {
        projectMaxOverrideInDays:
          projectContext.projectMaxRetentionOverrideInDays,
        isFresh: options.isFresh,
      },
    );
  }

  /*
   * The retention of a row created through its table's service - the REST
   * API's create - rather than ingested. The row names the resource it
   * belongs to and gets that resource's retention, as an ingested row of it
   * does: a Service's (a row that names no type is a Service's, as the rows
   * of the name-only ingest paths are), or a Host's, a cluster's, ...
   * (findResourceRetention). The caller names the resource, so only one of
   * the row's own project counts: one of another project, or an id that
   * names nothing, gives the project's retention, as a Monitor's rows get.
   *
   * Not memoized: the memo above is ingest's, and an id a request names
   * should not take one of its entries. A lookup that fails fails the
   * create, rather than stamping the row with a retention it may not have.
   */
  public static async getRetentionForCreatedRow(data: {
    projectId: ObjectID;
    primaryEntityId: ObjectID;
    primaryEntityType?: ServiceType | undefined;
  }): Promise<TelemetryRetention> {
    const projectContext: ProjectRetentionContext =
      await this.getProjectRetentionContext(data.projectId);

    const resourceRetention: ResourceRetention =
      await this.findResourceRetentionInProject(data);

    return await this.applyTelemetryRetentionCap(
      this.applyRetentionOverrideEdition({
        serviceName: "",
        primaryEntityId: data.primaryEntityId,
        primaryEntityType: data.primaryEntityType || ServiceType.OpenTelemetry,
        dataRententionInDays:
          resourceRetention.retainTelemetryDataForDays ||
          projectContext.projectRetentionInDays,
        serviceRetentionConfig: resourceRetention.telemetryRetentionConfig,
        serviceRetentionInDays: resourceRetention.retainTelemetryDataForDays,
        projectRetentionConfig: projectContext.projectRetentionConfig,
        projectRetentionInDays: projectContext.projectRetentionInDays,
      }),
      {
        projectMaxOverrideInDays:
          projectContext.projectMaxRetentionOverrideInDays,
      },
    );
  }

  private static async findResourceRetentionInProject(data: {
    projectId: ObjectID;
    primaryEntityId: ObjectID;
    primaryEntityType?: ServiceType | undefined;
  }): Promise<ResourceRetention> {
    // Not an id Postgres can look up, so no resource's.
    if (!ObjectID.isValidUUID(data.primaryEntityId.toString())) {
      return noResourceRetention();
    }

    if (
      !data.primaryEntityType ||
      data.primaryEntityType === ServiceType.OpenTelemetry
    ) {
      const service: Service | null = await ServiceService.findOneBy({
        query: {
          _id: data.primaryEntityId.toString(),
          projectId: data.projectId,
        },
        select: {
          retainTelemetryDataForDays: true,
          telemetryRetentionConfig: true,
        },
        props: {
          isRoot: true,
        },
      });

      return {
        retainTelemetryDataForDays: service?.retainTelemetryDataForDays ?? null,
        telemetryRetentionConfig: service?.telemetryRetentionConfig ?? null,
        projectId: service ? data.projectId : null,
      };
    }

    const resourceRetention: ResourceRetention =
      await this.findResourceRetention(
        data.primaryEntityId,
        data.primaryEntityType,
      );

    if (resourceRetention.projectId?.toString() !== data.projectId.toString()) {
      return noResourceRetention();
    }

    return resourceRetention;
  }

  /*
   * Look up per-resource retention overrides for non-Service telemetry,
   * memoized per (entityType, entityId) for 60 seconds.
   *
   * The memo lives HERE, in the callee, because no caller caches this. An
   * earlier comment claimed the signal services cache the resulting
   * TelemetryServiceMetadata under `serviceDictionary[serviceName]` — they
   * do store it there, but only AFTER `resolveTelemetryResource` has
   * already run, and none of the three (logs / traces / metrics) reads the
   * dictionary before calling in. Every resource block therefore reached
   * this lookup uncached: one Postgres findOneById per ResourceMetrics /
   * ResourceLogs / ResourceSpans entry per job. A retention edit made in
   * the UI propagates to newly stamped rows within the memo TTL (60s),
   * which is acceptable — see the memo declaration for the full staleness
   * rationale.
   *
   * Lookup errors are NOT memoized: a transient Postgres failure falls
   * back to "no override" for this call only, and the next resource block
   * retries — the same per-call fallback behaviour as before the memo.
   */
  private static async getResourceRetention(
    resourceId: ObjectID,
    primaryEntityType: ServiceType,
  ): Promise<ResourceRetention> {
    const memoKey: string = `${primaryEntityType}:${resourceId.toString()}`;

    // L1: in-process memo. Zero network cost, and no span.
    const memoedRetention: ResourceRetention | undefined =
      resourceRetentionInProcessMemo.get(memoKey);
    if (memoedRetention) {
      return memoedRetention;
    }

    return await this.loadResourceRetention(
      resourceId,
      primaryEntityType,
      memoKey,
    );
  }

  // A memo miss goes to Postgres, traced under getResourceRetention's name.
  @CaptureSpan({ name: "OTelIngestService.getResourceRetention" })
  private static async loadResourceRetention(
    resourceId: ObjectID,
    primaryEntityType: ServiceType,
    memoKey: string,
  ): Promise<ResourceRetention> {
    try {
      const retention: ResourceRetention = await this.findResourceRetention(
        resourceId,
        primaryEntityType,
      );
      resourceRetentionInProcessMemo.set(memoKey, retention);
      return retention;
    } catch (err) {
      logger.warn(
        `Per-resource retention lookup failed for ${primaryEntityType} ${resourceId.toString()}: ${
          err instanceof Error ? err.message : String(err)
        }`,
      );
    }
    return noResourceRetention();
  }

  /*
   * The uncached per-entity-type lookup underneath getResourceRetention.
   * Entity types that carry no retention override (Monitor, Unknown) fall
   * through to the "no override" default — that result is memoized too,
   * since re-deriving it is what the memo exists to avoid.
   */
  private static async findResourceRetention(
    resourceId: ObjectID,
    primaryEntityType: ServiceType,
  ): Promise<ResourceRetention> {
    if (primaryEntityType === ServiceType.Host) {
      const host: Host | null = await HostService.findOneById({
        id: resourceId,
        select: {
          retainTelemetryDataForDays: true,
          telemetryRetentionConfig: true,
          projectId: true,
        },
        props: { isRoot: true },
      });
      return {
        retainTelemetryDataForDays: host?.retainTelemetryDataForDays ?? null,
        telemetryRetentionConfig: host?.telemetryRetentionConfig ?? null,
        projectId: host?.projectId ?? null,
      };
    }
    if (primaryEntityType === ServiceType.DockerHost) {
      const dockerHost: DockerHost | null = await DockerHostService.findOneById(
        {
          id: resourceId,
          select: {
            retainTelemetryDataForDays: true,
            telemetryRetentionConfig: true,
            projectId: true,
          },
          props: { isRoot: true },
        },
      );
      return {
        retainTelemetryDataForDays:
          dockerHost?.retainTelemetryDataForDays ?? null,
        telemetryRetentionConfig: dockerHost?.telemetryRetentionConfig ?? null,
        projectId: dockerHost?.projectId ?? null,
      };
    }
    if (primaryEntityType === ServiceType.PodmanHost) {
      const podmanHost: PodmanHost | null = await PodmanHostService.findOneById(
        {
          id: resourceId,
          select: {
            retainTelemetryDataForDays: true,
            telemetryRetentionConfig: true,
            projectId: true,
          },
          props: { isRoot: true },
        },
      );
      return {
        retainTelemetryDataForDays:
          podmanHost?.retainTelemetryDataForDays ?? null,
        telemetryRetentionConfig: podmanHost?.telemetryRetentionConfig ?? null,
        projectId: podmanHost?.projectId ?? null,
      };
    }
    if (primaryEntityType === ServiceType.KubernetesCluster) {
      const cluster: KubernetesCluster | null =
        await KubernetesClusterService.findOneById({
          id: resourceId,
          select: {
            retainTelemetryDataForDays: true,
            telemetryRetentionConfig: true,
            projectId: true,
          },
          props: { isRoot: true },
        });
      return {
        retainTelemetryDataForDays: cluster?.retainTelemetryDataForDays ?? null,
        telemetryRetentionConfig: cluster?.telemetryRetentionConfig ?? null,
        projectId: cluster?.projectId ?? null,
      };
    }
    if (primaryEntityType === ServiceType.ProxmoxCluster) {
      const cluster: ProxmoxCluster | null =
        await ProxmoxClusterService.findOneById({
          id: resourceId,
          select: {
            retainTelemetryDataForDays: true,
            telemetryRetentionConfig: true,
            projectId: true,
          },
          props: { isRoot: true },
        });
      return {
        retainTelemetryDataForDays: cluster?.retainTelemetryDataForDays ?? null,
        telemetryRetentionConfig: cluster?.telemetryRetentionConfig ?? null,
        projectId: cluster?.projectId ?? null,
      };
    }

    if (primaryEntityType === ServiceType.OpenStackCloud) {
      const cluster: OpenStackCloud | null =
        await OpenStackCloudService.findOneById({
          id: resourceId,
          select: {
            retainTelemetryDataForDays: true,
            telemetryRetentionConfig: true,
            projectId: true,
          },
          props: { isRoot: true },
        });
      return {
        retainTelemetryDataForDays: cluster?.retainTelemetryDataForDays ?? null,
        telemetryRetentionConfig: cluster?.telemetryRetentionConfig ?? null,
        projectId: cluster?.projectId ?? null,
      };
    }
    if (primaryEntityType === ServiceType.VMwareVCenter) {
      const vcenter: VMwareVCenter | null =
        await VMwareVCenterService.findOneById({
          id: resourceId,
          select: {
            retainTelemetryDataForDays: true,
            telemetryRetentionConfig: true,
            projectId: true,
          },
          props: { isRoot: true },
        });
      return {
        retainTelemetryDataForDays: vcenter?.retainTelemetryDataForDays ?? null,
        telemetryRetentionConfig: vcenter?.telemetryRetentionConfig ?? null,
        projectId: vcenter?.projectId ?? null,
      };
    }
    if (primaryEntityType === ServiceType.XcpNgPool) {
      const pool: XcpNgPool | null = await XcpNgPoolService.findOneById({
        id: resourceId,
        select: {
          retainTelemetryDataForDays: true,
          telemetryRetentionConfig: true,
          projectId: true,
        },
        props: { isRoot: true },
      });
      return {
        retainTelemetryDataForDays: pool?.retainTelemetryDataForDays ?? null,
        telemetryRetentionConfig: pool?.telemetryRetentionConfig ?? null,
        projectId: pool?.projectId ?? null,
      };
    }
    if (primaryEntityType === ServiceType.IoTDevice) {
      const fleet: IoTFleet | null = await IoTFleetService.findOneById({
        id: resourceId,
        select: {
          retainTelemetryDataForDays: true,
          telemetryRetentionConfig: true,
          projectId: true,
        },
        props: { isRoot: true },
      });
      return {
        retainTelemetryDataForDays: fleet?.retainTelemetryDataForDays ?? null,
        telemetryRetentionConfig: fleet?.telemetryRetentionConfig ?? null,
        projectId: fleet?.projectId ?? null,
      };
    }
    if (primaryEntityType === ServiceType.CephCluster) {
      const cluster: CephCluster | null = await CephClusterService.findOneById({
        id: resourceId,
        select: {
          retainTelemetryDataForDays: true,
          telemetryRetentionConfig: true,
          projectId: true,
        },
        props: { isRoot: true },
      });
      return {
        retainTelemetryDataForDays: cluster?.retainTelemetryDataForDays ?? null,
        telemetryRetentionConfig: cluster?.telemetryRetentionConfig ?? null,
        projectId: cluster?.projectId ?? null,
      };
    }
    if (primaryEntityType === ServiceType.StorageArray) {
      const storageArray: StorageArray | null =
        await StorageArrayService.findOneById({
          id: resourceId,
          select: {
            retainTelemetryDataForDays: true,
            telemetryRetentionConfig: true,
            projectId: true,
          },
          props: { isRoot: true },
        });
      return {
        retainTelemetryDataForDays:
          storageArray?.retainTelemetryDataForDays ?? null,
        telemetryRetentionConfig:
          storageArray?.telemetryRetentionConfig ?? null,
        projectId: storageArray?.projectId ?? null,
      };
    }
    if (primaryEntityType === ServiceType.DatabaseServer) {
      const databaseServer: DatabaseServer | null =
        await DatabaseServerService.findOneById({
          id: resourceId,
          select: {
            retainTelemetryDataForDays: true,
            telemetryRetentionConfig: true,
            projectId: true,
          },
          props: { isRoot: true },
        });
      return {
        retainTelemetryDataForDays:
          databaseServer?.retainTelemetryDataForDays ?? null,
        telemetryRetentionConfig:
          databaseServer?.telemetryRetentionConfig ?? null,
        projectId: databaseServer?.projectId ?? null,
      };
    }
    if (primaryEntityType === ServiceType.DockerSwarmCluster) {
      const cluster: DockerSwarmCluster | null =
        await DockerSwarmClusterService.findOneById({
          id: resourceId,
          select: {
            retainTelemetryDataForDays: true,
            telemetryRetentionConfig: true,
            projectId: true,
          },
          props: { isRoot: true },
        });
      return {
        retainTelemetryDataForDays: cluster?.retainTelemetryDataForDays ?? null,
        telemetryRetentionConfig: cluster?.telemetryRetentionConfig ?? null,
        projectId: cluster?.projectId ?? null,
      };
    }
    if (primaryEntityType === ServiceType.ServerlessFunction) {
      const serverlessFunction: ServerlessFunction | null =
        await ServerlessFunctionService.findOneById({
          id: resourceId,
          select: {
            retainTelemetryDataForDays: true,
            telemetryRetentionConfig: true,
            projectId: true,
          },
          props: { isRoot: true },
        });
      return {
        retainTelemetryDataForDays:
          serverlessFunction?.retainTelemetryDataForDays ?? null,
        telemetryRetentionConfig:
          serverlessFunction?.telemetryRetentionConfig ?? null,
        projectId: serverlessFunction?.projectId ?? null,
      };
    }
    if (primaryEntityType === ServiceType.CloudResource) {
      const cloudResource: CloudResource | null =
        await CloudResourceService.findOneById({
          id: resourceId,
          select: {
            retainTelemetryDataForDays: true,
            telemetryRetentionConfig: true,
            projectId: true,
          },
          props: { isRoot: true },
        });
      return {
        retainTelemetryDataForDays:
          cloudResource?.retainTelemetryDataForDays ?? null,
        telemetryRetentionConfig:
          cloudResource?.telemetryRetentionConfig ?? null,
        projectId: cloudResource?.projectId ?? null,
      };
    }
    if (primaryEntityType === ServiceType.RealUserMonitor) {
      const rumApplication: RumApplication | null =
        await RumApplicationService.findOneById({
          id: resourceId,
          select: {
            retainTelemetryDataForDays: true,
            telemetryRetentionConfig: true,
            projectId: true,
          },
          props: { isRoot: true },
        });
      return {
        retainTelemetryDataForDays:
          rumApplication?.retainTelemetryDataForDays ?? null,
        telemetryRetentionConfig:
          rumApplication?.telemetryRetentionConfig ?? null,
        projectId: rumApplication?.projectId ?? null,
      };
    }
    return noResourceRetention();
  }

  @CaptureSpan()
  public static getMetricFromDatapoint(data: {
    dbMetric: Metric;
    datapoint: JSONObject;
    aggregationTemporality: OtelAggregationTemporality;
    isMonotonic: boolean | undefined;
    primaryEntityId: ObjectID;
    serviceName: string;
  }): Metric {
    const { dbMetric, datapoint, aggregationTemporality, isMonotonic } = data;

    const newDbMetric: Metric = Metric.fromJSON(
      dbMetric.toJSON(),
      Metric,
    ) as Metric;

    // Handle start timestamp safely
    if (datapoint["startTimeUnixNano"]) {
      try {
        let startTimeUnixNano: number;
        if (typeof datapoint["startTimeUnixNano"] === "string") {
          startTimeUnixNano = parseFloat(datapoint["startTimeUnixNano"]);
          if (isNaN(startTimeUnixNano)) {
            startTimeUnixNano = OneUptimeDate.getCurrentDateAsUnixNano();
          }
        } else {
          startTimeUnixNano =
            (datapoint["startTimeUnixNano"] as number) ||
            OneUptimeDate.getCurrentDateAsUnixNano();
        }
        newDbMetric.startTimeUnixNano = startTimeUnixNano;
        newDbMetric.startTime = OneUptimeDate.fromUnixNano(startTimeUnixNano);
      } catch {
        const currentNano: number = OneUptimeDate.getCurrentDateAsUnixNano();
        newDbMetric.startTimeUnixNano = currentNano;
        newDbMetric.startTime = OneUptimeDate.getCurrentDate();
      }
    }

    // Handle end timestamp safely
    if (datapoint["timeUnixNano"]) {
      try {
        let timeUnixNano: number;
        if (typeof datapoint["timeUnixNano"] === "string") {
          timeUnixNano = parseFloat(datapoint["timeUnixNano"]);
          if (isNaN(timeUnixNano)) {
            timeUnixNano = OneUptimeDate.getCurrentDateAsUnixNano();
          }
        } else {
          timeUnixNano =
            (datapoint["timeUnixNano"] as number) ||
            OneUptimeDate.getCurrentDateAsUnixNano();
        }
        newDbMetric.timeUnixNano = timeUnixNano;
        newDbMetric.time = OneUptimeDate.fromUnixNano(timeUnixNano);
      } catch {
        const currentNano: number = OneUptimeDate.getCurrentDateAsUnixNano();
        newDbMetric.timeUnixNano = currentNano;
        newDbMetric.time = OneUptimeDate.getCurrentDate();
      }
    }

    if (Object.keys(datapoint).includes("asInt")) {
      newDbMetric.value = datapoint["asInt"] as number;
    } else if (Object.keys(datapoint).includes("asDouble")) {
      newDbMetric.value = datapoint["asDouble"] as number;
    }

    newDbMetric.count = datapoint["count"] as number;
    newDbMetric.sum = datapoint["sum"] as number;

    newDbMetric.min = datapoint["min"] as number;
    newDbMetric.max = datapoint["max"] as number;

    newDbMetric.bucketCounts = datapoint["bucketCounts"] as Array<number>;
    newDbMetric.explicitBounds = datapoint["explicitBounds"] as Array<number>;

    if (!newDbMetric.value) {
      newDbMetric.value = newDbMetric.sum;
    }

    // attrbutes

    if (Object.keys(datapoint).includes("attributes")) {
      if (!newDbMetric.attributes) {
        newDbMetric.attributes = {};
      }

      newDbMetric.attributes = {
        ...TelemetryUtil.getAttributesForServiceIdAndServiceName({
          serviceId: data.primaryEntityId,
          serviceName: data.serviceName,
        }),
        ...TelemetryUtil.getAttributes({
          items: (datapoint["attributes"] as JSONArray) || [],
          prefixKeysWithString: "",
        }),
      };
    }

    newDbMetric.attributeKeys = TelemetryUtil.getAttributeKeys(
      newDbMetric.attributes,
    );

    // aggregationTemporality

    if (aggregationTemporality) {
      if (aggregationTemporality === OtelAggregationTemporality.Cumulative) {
        newDbMetric.aggregationTemporality = AggregationTemporality.Cumulative;
      }

      if (aggregationTemporality === OtelAggregationTemporality.Delta) {
        newDbMetric.aggregationTemporality = AggregationTemporality.Delta;
      }
    }

    if (isMonotonic !== undefined) {
      newDbMetric.isMonotonic = isMonotonic;
    }

    return newDbMetric;
  }
}
