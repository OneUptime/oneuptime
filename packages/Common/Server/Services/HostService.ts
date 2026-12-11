import ProjectReferencesService, {
  ProjectReferenceWrite,
} from "./ProjectReferencesService";
import ProbePendingWorkHints from "../Utils/Probe/ProbePendingWorkHints";
import { ProbePendingWorkFeature } from "../../Types/Probe/ProbePendingWork";
import HostCollectionRules, {
  HOST_COLLECTION_SAVED_SELECT,
  HostCollectionWriteChange,
  SavedHostCollectionState,
} from "../Utils/HostCollection/HostCollectionRules";
import HostProbeCollectionStore, {
  HostCollectionReportOutcome,
} from "../Utils/HostCollection/HostProbeCollectionStore";
import {
  HostCollectionJob,
  HostCollectionReport,
} from "../../Types/HostCollection/HostProbeCollection";
import HostLabelRuleEngineService from "./HostLabelRuleEngineService";
import HostOwnerRuleEngineService from "./HostOwnerRuleEngineService";
import Model from "../../Models/DatabaseModels/Host";
import Label from "../../Models/DatabaseModels/Label";
import { OnCreate, OnDelete, OnUpdate } from "../Types/Database/Hooks";
import CreateBy from "../Types/Database/CreateBy";
import DeleteBy from "../Types/Database/DeleteBy";
import UpdateBy from "../Types/Database/UpdateBy";
import ResourceAiAccessSettings, {
  ResourceAiAccessFeedItem,
  ResourceAiAccessWriteCarryForward,
} from "../Utils/AI/ResourceAccess/ResourceAiAccessSettings";
import ResourceAiDeleteCleanup from "../Utils/AI/ResourceAccess/ResourceAiDeleteCleanup";
import AiResourceType from "../../Types/ResourceAiAgent/AiResourceType";
import HostFeedService from "./HostFeedService";
import { HostFeedEventType } from "../../Models/DatabaseModels/HostFeed";
import ResourceFeedUtil from "../Utils/ResourceFeed/ResourceFeedUtil";
import { Blue500, Gray500, Green500, Yellow500 } from "../../Types/BrandColors";
import { JSONObject } from "../../Types/JSON";
import URL from "../../Types/API/URL";
import DatabaseConfig from "../DatabaseConfig";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import ReceivingCoverage from "../Utils/Telemetry/ReceivingCoverage";
import DiscoveredResourceCreate, {
  DiscoveredResourceNaming,
  NamedAfterIdentityOptions,
  namedAfterIdentity,
} from "../Utils/Telemetry/DiscoveredResourceCreate";
import DiscoveredResourceUpdate, {
  MatchColumn,
  matchedOnIdentifier,
} from "../Utils/Telemetry/DiscoveredResourceUpdate";
import ResourceHeartbeat, {
  ResourceHeartbeatResult,
} from "../Utils/Telemetry/ResourceHeartbeat";
import ObjectID from "../../Types/ObjectID";
import QueryHelper from "../Types/Database/QueryHelper";
import OneUptimeDate from "../../Types/Date";
import LIMIT_MAX from "../../Types/Database/LimitMax";
import GlobalCache from "../Infrastructure/GlobalCache";
import InProcessMemo from "../Utils/InProcessMemo";
import logger, { LogAttributes } from "../Utils/Logger";
import { canonicalizeEntityValue } from "../../Utils/Telemetry/EntityKey";
import crypto from "crypto";
import { mdText, MarkdownText } from "../../Utils/Markdown/FeedMarkdown";
import HostCollectorAgentCache from "../Utils/HostCollector/HostCollectorAgentCache";
import DiscoveredResourceIdCache from "../Utils/Telemetry/DiscoveredResourceIdCache";
import { HostReadingColumns } from "../Utils/Telemetry/HostReadingsScan";
import DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import Query from "../Types/Database/Query";
import Select from "../Types/Database/Select";
import Sort from "../Types/Database/Sort";
import SortOrder from "../../Types/BaseDatabase/SortOrder";
import { HostCollectorConfigStatus } from "../../Types/HostCollector/HostCollector";
import HostOperatingSystem from "../../Utils/Host/HostOperatingSystem";
import {
  HOST_DISK_NEAR_FULL_PERCENT,
  HOST_INODES_NEAR_FULL_PERCENT,
  HOST_LOAD_PER_CORE_HIGH,
  HOST_MEMORY_HIGH_PERCENT,
  HOST_SWAP_HIGH_PERCENT,
} from "../../Types/Host/HostHealth";

const LAST_SEEN_CACHE_NAMESPACE: string = "host-last-seen";
const LAST_SEEN_THROTTLE_SECONDS: number = 60;

const LABELS_APPLIED_CACHE_NAMESPACE: string = "host-labels-applied";
const LABELS_APPLIED_CACHE_TTL_SECONDS: number = 60;

// The columns that decide the config a managed host runs (HostCollectorAgent).
export const HOST_COLLECTOR_STATE_COLUMNS: ReadonlyArray<string> = [
  "labels",
  "collectorConfigId",
  "isCollectorConfigPinned",
  "collectorFailedConfigHash",
  "osType",
];

/*
 * A host is matched to its telemetry by host.name, and named after it unless
 * somebody gives it a display name of their own (DiscoveredResourceCreate).
 */
const HOST_IDENTITY: NamedAfterIdentityOptions = {
  identityColumn: "hostIdentifier",
  resourceName: "host",
  identityName: "host name",
};

const HOST_NAMING: DiscoveredResourceNaming<Model> =
  namedAfterIdentity<Model>(HOST_IDENTITY);

const HOST_MATCH_COLUMN: MatchColumn = matchedOnIdentifier(HOST_IDENTITY);

/*
 * What `findOrCreateByHostIdentifier` memoizes: the resolved row's id plus
 * the identifier it converged to. A flat shape rather than the Model itself
 * so a memo hit hands every caller a FRESH Model instance — the resolving
 * call and a memoed call must not share one mutable entity object.
 */
interface HostResolution {
  hostIdStr: string;
  hostIdentifier: string;
}

/*
 * Per-process memo for `(projectId, canonical hostIdentifier) -> Host`.
 *
 * `findOrCreateByHostIdentifier` ran an unconditional Postgres SELECT per
 * call, and the metrics ingest path calls it once per unique host per job
 * (the host-enrichment aggregation loop) on top of `autoDiscoverHost`'s
 * Redis-cache misses — for a fleet of workers chewing hostmetrics batches
 * that is a steady stream of identical case-insensitive lookups for rows
 * that change never. Same L1 shape as the service-resolution memo in
 * OpenTelemetryIngestService: 60-second TTL, bounded because host
 * identifiers arrive from collector-controlled resource attributes.
 *
 * ONLY positive resolutions (the host exists / was just created) are
 * memoized, and only on success. There is deliberately no negative
 * caching: the miss path must keep falling through to the create, so a
 * create that loses a concurrent race still throws its unique-violation
 * into the existing catch-and-refetch handling unchanged.
 *
 * A host deleted in this process is forgotten here at once, with its ids in
 * the ingest caches (DiscoveredResourceIdCache), so its agent's next batch
 * finds no row and creates it again instead of being handed the deleted id.
 * Another process keeps the entry for at most the TTL; a caller that learns
 * the id names a deleted host asks again with bypassMemo.
 */
const HOST_RESOLUTION_MEMO_TTL_IN_MS: number = 60 * 1000;
const HOST_RESOLUTION_MEMO_MAX_ENTRIES: number = 10_000;
const hostResolutionInProcessMemo: InProcessMemo<HostResolution> =
  new InProcessMemo<HostResolution>({
    ttlInMs: HOST_RESOLUTION_MEMO_TTL_IN_MS,
    maxEntries: HOST_RESOLUTION_MEMO_MAX_ENTRIES,
  });

DiscoveredResourceIdCache.registerLocalLayer(
  "Host",
  (entry: { projectId: string; identity: string }): void => {
    hostResolutionInProcessMemo.delete(
      `${entry.projectId}:${canonicalizeEntityValue(entry.identity)}`,
    );
  },
);

/*
 * The columns HostHealth reads, with what a list of hosts shows of each:
 * what HostService.findHostsThatMayNeedAttention reads, and what the Hosts
 * list and a host's page select to say the same.
 */
export const HOST_HEALTH_SELECT: Select<Model> = {
  _id: true,
  name: true,
  hostIdentifier: true,
  osType: true,
  createdAt: true,
  otelCollectorStatus: true,
  lastSeenAt: true,
  cpuCores: true,
  latestCpuPercent: true,
  latestMemoryPercent: true,
  latestSwapPercent: true,
  latestDiskPercent: true,
  latestDiskMountpoint: true,
  latestInodesPercent: true,
  latestInodesMountpoint: true,
  latestLoadAverage15m: true,
  failedSystemdUnitCount: true,
  failedSystemdUnits: true,
  readingsUpdatedAt: true,
  collectorInstanceUid: true,
  collectorRegisteredAt: true,
  collectorConfigStatus: true,
  isCollectorHealthy: true,
};

/*
 * How many hosts each of the conditions below reads at most. A fleet with
 * more hosts than this past one line is told that the list is cut short.
 */
export const HOST_NEEDS_ATTENTION_LIMIT_PER_CONDITION: number = 500;

export interface HostsThatMayNeedAttention {
  hosts: Array<Model>;
  // A condition matched more hosts than it reads.
  isTruncated: boolean;
}

/*
 * The conditions under which a host may need attention, each one of
 * HostHealth's lines (the rules decide; these only find the candidates),
 * and the column its hosts are read in the order of - the worst first.
 */
export interface HostNeedsAttentionCondition {
  name: string;
  query: Query<Model>;
  sort: Sort<Model>;
}

export function getHostNeedsAttentionConditions(): Array<HostNeedsAttentionCondition> {
  return [
    {
      // Stopped reporting.
      name: "not-reporting",
      query: { otelCollectorStatus: "disconnected" },
      sort: { lastSeenAt: SortOrder.Descending },
    },
    {
      // Never reported: starting, or waiting for its first data.
      name: "no-data",
      query: { lastSeenAt: QueryHelper.isNull() },
      sort: { createdAt: SortOrder.Descending },
    },
    {
      name: "disk",
      query: {
        latestDiskPercent: QueryHelper.greaterThan(HOST_DISK_NEAR_FULL_PERCENT),
      },
      sort: { latestDiskPercent: SortOrder.Descending },
    },
    {
      name: "inodes",
      query: {
        latestInodesPercent: QueryHelper.greaterThan(
          HOST_INODES_NEAR_FULL_PERCENT,
        ),
      },
      sort: { latestInodesPercent: SortOrder.Descending },
    },
    {
      name: "memory",
      query: {
        latestMemoryPercent: QueryHelper.greaterThan(HOST_MEMORY_HIGH_PERCENT),
      },
      sort: { latestMemoryPercent: SortOrder.Descending },
    },
    {
      name: "swap",
      query: {
        latestSwapPercent: QueryHelper.greaterThan(HOST_SWAP_HIGH_PERCENT),
      },
      sort: { latestSwapPercent: SortOrder.Descending },
    },
    {
      name: "load",
      query: {
        latestLoadAverage15m: QueryHelper.greaterThanOtherColumnTimes({
          columnName: "cpuCores",
          factor: HOST_LOAD_PER_CORE_HIGH,
        }),
      },
      sort: { latestLoadAverage15m: SortOrder.Descending },
    },
    {
      name: "failed-units",
      query: { failedSystemdUnitCount: QueryHelper.greaterThan(0) },
      sort: { failedSystemdUnitCount: SortOrder.Descending },
    },
    {
      name: "collector-config-failed",
      query: { collectorConfigStatus: HostCollectorConfigStatus.Failed },
      sort: { collectorRegisteredAt: SortOrder.Descending },
    },
    {
      name: "collector-error",
      query: { isCollectorHealthy: false },
      sort: { collectorRegisteredAt: SortOrder.Descending },
    },
  ];
}

interface HostWriteCarryForward {
  hostCollectionCreateChange?: HostCollectionWriteChange | null | undefined;
  hostCollectionChanges?: Array<HostCollectionWriteChange> | undefined;
}

export class Service extends ProjectReferencesService<Model> {
  public constructor() {
    super(Model);
  }

  /*
   * `collectionProbe` is checked by HostCollectionRules so self-hosted global
   * probes are allowed while OneUptime Cloud shared probes and other projects'
   * probes are refused.
   */
  protected override getRelationsCheckedByService(
    _write?: ProjectReferenceWrite,
  ): Array<string> {
    return ["collectionProbe"];
  }

  @CaptureSpan()
  public async claimForProbeCollection(data: {
    probeId: ObjectID;
    runningHostIds: Array<string>;
    limit: number;
  }): Promise<Array<HostCollectionJob>> {
    return await HostProbeCollectionStore.claimDueHosts(this, data);
  }

  @CaptureSpan()
  public async getNextProbeCollectionDueAt(data: {
    probeId: ObjectID;
    after: Date;
  }): Promise<Date | null> {
    return await HostProbeCollectionStore.getNextCollectionDueAt(this, data);
  }

  @CaptureSpan()
  public async recordProbeCollectionReport(data: {
    probeId: ObjectID;
    report: HostCollectionReport;
  }): Promise<HostCollectionReportOutcome> {
    return await HostProbeCollectionStore.recordCollectionReport(this, data);
  }

  @CaptureSpan()
  public async retryProbeCollection(data: {
    hostId: ObjectID;
    projectId: ObjectID;
  }): Promise<boolean> {
    return await HostProbeCollectionStore.retryHostCollection(this, data);
  }

  /*
   * The hosts of a project that may need attention, for the Hosts list's
   * Needs attention card: one read per line HostHealth draws, each as the
   * caller (their read permissions and label access apply), the worst of
   * each first, and the hosts of all of them once each. HostHealth then
   * says which do and why - so the card, the list and a host's page agree.
   * Archived hosts are left out, as the list leaves them out.
   */
  @CaptureSpan()
  public async findHostsThatMayNeedAttention(data: {
    projectId: ObjectID;
    props: DatabaseCommonInteractionProps;
  }): Promise<HostsThatMayNeedAttention> {
    const conditions: Array<HostNeedsAttentionCondition> =
      getHostNeedsAttentionConditions();

    const results: Array<Array<Model>> = await Promise.all(
      conditions.map(
        (condition: HostNeedsAttentionCondition): Promise<Array<Model>> => {
          return this.findBy({
            query: {
              ...condition.query,
              projectId: data.projectId,
              isArchived: false,
            } as Query<Model>,
            select: HOST_HEALTH_SELECT,
            sort: condition.sort,
            limit: HOST_NEEDS_ATTENTION_LIMIT_PER_CONDITION,
            skip: 0,
            props: data.props,
          });
        },
      ),
    );

    const byId: Map<string, Model> = new Map<string, Model>();
    let isTruncated: boolean = false;

    for (const hosts of results) {
      if (hosts.length >= HOST_NEEDS_ATTENTION_LIMIT_PER_CONDITION) {
        isTruncated = true;
      }
      for (const host of hosts) {
        const id: string | undefined = host._id?.toString();
        if (id && !byId.has(id)) {
          byId.set(id, host);
        }
      }
    }

    return { hosts: Array.from(byId.values()), isTruncated: isTruncated };
  }

  @CaptureSpan()
  protected override async onCreateSuccess(
    onCreate: OnCreate<Model>,
    createdItem: Model,
  ): Promise<Model> {
    if (createdItem.projectId && createdItem.id) {
      /*
       * Run label rule first so rule-added labels are persisted before
       * owner rules run. Owner rules re-fetch labels, so this lets owner
       * rules key on rule-added labels.
       */
      Promise.resolve()
        .then(async () => {
          await HostLabelRuleEngineService.applyRulesToHost(createdItem);
        })
        .then(async () => {
          await HostOwnerRuleEngineService.applyRulesToHost(createdItem);
        })
        .catch((error: Error) => {
          logger.error(
            `Error applying host rules in HostService.onCreateSuccess: ${error}`,
            {
              projectId: createdItem.projectId?.toString(),
              hostId: createdItem.id?.toString(),
            } as LogAttributes,
          );
        });
    }
    /*
     * The overview page can say what this host looks like now; only
     * the feed can say why it exists at all - whether a person added it or
     * ingest registered it the first time telemetry named it. Fire and
     * forget: a feed write must never fail the create it describes.
     */
    this.writeHostCreatedFeed(createdItem, onCreate).catch((error: Error) => {
      logger.error(error);
    });

    const createCarry: HostWriteCarryForward | null =
      (onCreate.carryForward as HostWriteCarryForward | null) || null;

    if (createCarry?.hostCollectionCreateChange?.probeId) {
      ProbePendingWorkHints.markPendingWithoutWaiting(
        createCarry.hostCollectionCreateChange.probeId,
        ProbePendingWorkFeature.HostCollection,
      );
    }

    return createdItem;
  }

  @CaptureSpan()
  public async findOrCreateByHostIdentifier(data: {
    projectId: ObjectID;
    hostIdentifier: string;
    /*
     * Skip the in-process memo and look the row up (the memo is then
     * refreshed with what was found or created). For a caller that learned
     * the memoed id names a host deleted since: the memo is never
     * invalidated by a delete, so it keeps that id for up to its TTL.
     */
    bypassMemo?: boolean | undefined;
    /*
     * The collector OneUptime manages on the host asked for its config
     * before the host sent any telemetry (HostCollectorAgent). The host is
     * created without a last-seen time or a "connected" status: those say
     * its telemetry arrives, which it has not yet.
     */
    isRegisteredByCollectorManagement?: boolean | undefined;
  }): Promise<Model> {
    /*
     * Canonicalize the identifier (trim + lowercase, matching
     * QueryHelper.findWithSameText). Host identity comes from the OTel
     * `host.name` resource attribute, whose casing is not stable across
     * batches — Windows in particular surfaces the hostname uppercased
     * (`COMPUTERNAME`-style, e.g. PRIMARY01) from some resource detectors
     * and lowercased from others, so the same physical host arrives as
     * both `PRIMARY01` and `primary01`. Ingest already canonicalizes
     * host.name (OtelIngestBaseService.normalizeHostNameAttributesInPlace);
     * we repeat it here so the method is correct for any caller.
     */
    const hostIdentifier: string = canonicalizeEntityValue(data.hostIdentifier);

    /*
     * L1: in-process memo. The canonical identifier is the memo key, so
     * every casing of one host collapses onto the entry the previous batch
     * wrote — the same folding the SQL predicate below performs. A hit
     * skips the SELECT (and the already-converged identifier write) that
     * the resolving call performed within the last minute.
     */
    const memoKey: string = `${data.projectId.toString()}:${hostIdentifier}`;
    const memoedResolution: HostResolution | undefined = data.bypassMemo
      ? undefined
      : hostResolutionInProcessMemo.get(memoKey);
    if (memoedResolution) {
      const memoedHost: Model = new Model();
      memoedHost._id = memoedResolution.hostIdStr;
      memoedHost.projectId = data.projectId;
      memoedHost.hostIdentifier = memoedResolution.hostIdentifier;
      return memoedHost;
    }

    /*
     * Look up case-insensitively. The unique guard on name/hostIdentifier
     * (DatabaseService.checkUniqueColumnBy -> QueryHelper.findWithSameText)
     * already compares case-insensitively, so a case-sensitive lookup here
     * would miss an existing row, then fail to create it ("Host with the
     * same name already exists"), and permanently wedge ingest for that
     * host. Mirrors LabelService.findOrCreateLabelByName.
     */
    const existingHost: Model | null = await this.findOneBy({
      query: {
        projectId: data.projectId,
        hostIdentifier: QueryHelper.findWithSameText(hostIdentifier),
      },
      select: {
        _id: true,
        projectId: true,
        hostIdentifier: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (existingHost) {
      /*
       * Converge a legacy mixed-case identifier onto the canonical form so
       * the stored resource.host.name (also canonicalized at ingest) keeps
       * matching the host-detail page filter. Best-effort — never block
       * ingest on it. Updates don't re-run the unique guard, so writing the
       * host's own canonical identifier cannot collide.
       */
      if (
        existingHost._id &&
        existingHost.hostIdentifier &&
        existingHost.hostIdentifier !== hostIdentifier
      ) {
        try {
          await this.updateOneById({
            id: new ObjectID(existingHost._id.toString()),
            data: {
              hostIdentifier: hostIdentifier,
            },
            props: {
              isRoot: true,
            },
          });
          existingHost.hostIdentifier = hostIdentifier;
        } catch (err) {
          logger.warn(
            `HostService: failed to canonicalize hostIdentifier for host ${existingHost._id.toString()}: ${
              err instanceof Error ? err.message : String(err)
            }`,
          );
        }
      }

      /*
       * Memoize the identifier the row ACTUALLY holds (post-convergence,
       * or the legacy casing when the best-effort update failed) so a memo
       * hit returns exactly what a repeated lookup would have.
       */
      if (existingHost._id) {
        hostResolutionInProcessMemo.set(memoKey, {
          hostIdStr: existingHost._id.toString(),
          hostIdentifier: existingHost.hostIdentifier || hostIdentifier,
        });
      }

      return existingHost;
    }

    try {
      const newHost: Model = new Model();
      newHost.projectId = data.projectId;
      newHost.name = hostIdentifier;
      newHost.hostIdentifier = hostIdentifier;
      if (!data.isRegisteredByCollectorManagement) {
        newHost.otelCollectorStatus = "connected";
        newHost.lastSeenAt = OneUptimeDate.getCurrentDate();
      }

      const createdHost: Model = await this.create({
        data: newHost,
        props: {
          isRoot: true,
        },
      });

      if (createdHost._id) {
        hostResolutionInProcessMemo.set(memoKey, {
          hostIdStr: createdHost._id.toString(),
          hostIdentifier: hostIdentifier,
        });
      }

      return createdHost;
    } catch {
      /*
       * Either two ingest workers raced to create the same host, or a
       * host with this identifier in a different case already existed and
       * the unique guard rejected the insert. Re-resolve case-insensitively
       * so the caller still gets the existing row instead of throwing.
       */
      const reFetchedHost: Model | null = await this.findOneBy({
        query: {
          projectId: data.projectId,
          hostIdentifier: QueryHelper.findWithSameText(hostIdentifier),
        },
        select: {
          _id: true,
          projectId: true,
          hostIdentifier: true,
        },
        props: {
          isRoot: true,
        },
      });

      if (reFetchedHost) {
        /*
         * The refetch after a lost create race emits the same SELECT as
         * the cold lookup, and a first-contact stampede on a brand-new
         * host is exactly when this branch runs hot — memoize it like the
         * other two resolution paths (mirrors the service-resolution
         * cache's create-race handling).
         */
        if (reFetchedHost._id) {
          hostResolutionInProcessMemo.set(memoKey, {
            hostIdStr: reFetchedHost._id.toString(),
            hostIdentifier: reFetchedHost.hostIdentifier || hostIdentifier,
          });
        }

        return reFetchedHost;
      }

      throw new Error("Failed to create or find host: " + hostIdentifier);
    }
  }

  @CaptureSpan()
  public async updateLastSeen(
    hostId: ObjectID,
    extra?: {
      osType?: string | undefined;
      // os.name: "Android" makes the host's OS type android (HostOperatingSystem).
      osName?: string | undefined;
      osVersion?: string | undefined;
      hostId?: string | undefined;
      hostArch?: string | undefined;
      hostType?: string | undefined;
      hostIpAddresses?: string | undefined;
      cpuCores?: number | undefined;
      totalMemoryBytes?: number | undefined;
      processCount?: number | undefined;
      agentVersion?: string | undefined;
      deploymentEnvironment?: string | undefined;
      runtimeName?: string | undefined;
      runtimeVersion?: string | undefined;
      cloudProvider?: string | undefined;
      cloudPlatform?: string | undefined;
      cloudRegion?: string | undefined;
      cloudAccountId?: string | undefined;
      /*
       * What the host reported in this batch - CPU, memory, swap, the
       * fullest disk, inodes, load, when it started, failed systemd units
       * (HostReadingsScan). Only what the batch carried is set.
       */
      readings?: HostReadingColumns | undefined;
    },
  ): Promise<ResourceHeartbeatResult> {
    /*
     * Throttle: the same telemetry batch repeats every metric/log/trace
     * push and re-sends identical host metadata. Skip the DB write when
     * we recently wrote the exact same values; only refresh `lastSeenAt`
     * once per throttle window. If any extra value changed (e.g. cpuCores
     * updated, IP address changed), bust the cache and write immediately.
     */
    const extrasFingerprint: string = this.fingerprintExtras(extra);

    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const liveness: any = {
      lastSeenAt: OneUptimeDate.getCurrentDate(),
      otelCollectorStatus: "connected",
    };

    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const metadata: any = {};

    /*
     * An Android device sends os.type=linux, the kernel's name, and
     * os.name=Android: the host's OS is Android (#9804).
     */
    const osType: string | undefined = HostOperatingSystem.getOsType({
      osType: extra?.osType,
      osName: extra?.osName,
    });
    if (osType) {
      metadata.osType = osType;
    }
    if (extra?.osVersion) {
      metadata.osVersion = extra.osVersion;
    }
    if (extra?.hostId) {
      metadata.hostId = extra.hostId;
    }
    if (extra?.hostArch) {
      metadata.hostArch = extra.hostArch;
    }
    if (extra?.hostType) {
      metadata.hostType = extra.hostType;
    }
    if (extra?.hostIpAddresses) {
      metadata.hostIpAddresses = extra.hostIpAddresses;
    }
    if (extra?.cpuCores !== undefined) {
      metadata.cpuCores = extra.cpuCores;
    }
    if (extra?.totalMemoryBytes !== undefined) {
      metadata.totalMemoryBytes = extra.totalMemoryBytes;
    }
    if (extra?.processCount !== undefined) {
      metadata.processCount = extra.processCount;
    }
    /*
     * No container runtime, Docker host or Kubernetes cluster: a Host is a
     * machine's own telemetry, and the ingest refuses every resource that
     * names one (Common/Utils/Telemetry/HostResource, issue #11257). Docker
     * and Podman hosts and Kubernetes nodes have their own rows.
     */
    if (extra?.agentVersion) {
      metadata.agentVersion = extra.agentVersion;
    }
    if (extra?.deploymentEnvironment) {
      metadata.deploymentEnvironment = extra.deploymentEnvironment;
    }
    if (extra?.runtimeName) {
      metadata.runtimeName = extra.runtimeName;
    }
    if (extra?.runtimeVersion) {
      metadata.runtimeVersion = extra.runtimeVersion;
    }
    if (extra?.cloudProvider) {
      metadata.cloudProvider = extra.cloudProvider;
    }
    if (extra?.cloudPlatform) {
      metadata.cloudPlatform = extra.cloudPlatform;
    }
    if (extra?.cloudRegion) {
      metadata.cloudRegion = extra.cloudRegion;
    }
    if (extra?.cloudAccountId) {
      metadata.cloudAccountId = extra.cloudAccountId;
    }

    /*
     * The host's readings ride along with the rest of its metadata, and say
     * when they were taken. Like the process count they are gauges that
     * move on every scrape, so they are not part of the fingerprint below:
     * they are written with whichever write the throttle admits, about once
     * a minute, never forcing one of their own.
     */
    const readingKeys: Array<string> = Object.keys(extra?.readings || {});
    if (extra?.readings && readingKeys.length > 0) {
      for (const key of readingKeys) {
        const value: unknown = (extra.readings as Record<string, unknown>)[key];
        if (value !== undefined) {
          metadata[key] = value;
        }
      }
      metadata.readingsUpdatedAt = OneUptimeDate.getCurrentDate();
    }

    /*
     * One gated, non-blocking heartbeat write. The gates, the fail-open /
     * fail-closed split and the liveness-only fallback all live in
     * ResourceHeartbeat — see there for why this row's throttle used to
     * provide no throttling at all.
     */
    return await ResourceHeartbeat.write({
      service: this,
      id: hostId,
      cacheNamespace: LAST_SEEN_CACHE_NAMESPACE,
      throttleInSeconds: LAST_SEEN_THROTTLE_SECONDS,
      liveness: liveness,
      metadata: metadata,
      fingerprint: extrasFingerprint,
      describe: `host ${hostId.toString()}`,
    });
  }

  private fingerprintExtras(extra?: {
    osType?: string | undefined;
    osName?: string | undefined;
    osVersion?: string | undefined;
    hostId?: string | undefined;
    hostArch?: string | undefined;
    hostType?: string | undefined;
    hostIpAddresses?: string | undefined;
    cpuCores?: number | undefined;
    totalMemoryBytes?: number | undefined;
    processCount?: number | undefined;
    agentVersion?: string | undefined;
    deploymentEnvironment?: string | undefined;
    runtimeName?: string | undefined;
    runtimeVersion?: string | undefined;
    cloudProvider?: string | undefined;
    cloudPlatform?: string | undefined;
    cloudRegion?: string | undefined;
    cloudAccountId?: string | undefined;
  }): string {
    const normalized: Record<string, string | number | null> = {
      osType: extra?.osType ?? null,
      osName: extra?.osName ?? null,
      osVersion: extra?.osVersion ?? null,
      hostId: extra?.hostId ?? null,
      hostArch: extra?.hostArch ?? null,
      hostType: extra?.hostType ?? null,
      hostIpAddresses: extra?.hostIpAddresses ?? null,
      /*
       * cpuCores / totalMemoryBytes / processCount are DELIBERATELY not
       * hashed. They are per-scrape gauges, and `system.processes.count` in
       * particular is partitioned by process.status and summed, so it changes
       * on essentially every scrape. Hashing them made the throttle key differ
       * every time and the 60s window never engaged — for exactly the hosts
       * producing the most batches, which is the worst possible place to lose
       * a throttle. The columns are still written; they simply ride along on
       * whatever write the throttle admits rather than forcing one. The
       * host's readings (CPU, memory, disk, load, uptime, failed units) are
       * left out for the same reason.
       */
      agentVersion: extra?.agentVersion ?? null,
      deploymentEnvironment: extra?.deploymentEnvironment ?? null,
      runtimeName: extra?.runtimeName ?? null,
      runtimeVersion: extra?.runtimeVersion ?? null,
      cloudProvider: extra?.cloudProvider ?? null,
      cloudPlatform: extra?.cloudPlatform ?? null,
      cloudRegion: extra?.cloudRegion ?? null,
      cloudAccountId: extra?.cloudAccountId ?? null,
    };

    /*
     * Change detection only, but the payload carries the cloud account id,
     * so it is hashed with SHA-256 rather than SHA-1. The value lives in the
     * heartbeat throttle's cache, so the switch costs each host one extra
     * metadata write after a deploy, nothing more.
     */
    return crypto
      .createHash("sha256")
      .update(JSON.stringify(normalized))
      .digest("hex");
  }

  /**
   * Additively attach labels to a host. Existing labels are never
   * removed — manual labels set via the UI survive ingest. The set
   * of labelIds passed in is fingerprinted and cached for 60s so the
   * common case (steady-state collector pushing the same label set
   * every batch) costs one in-memory lookup, not a join-table scan.
   */
  @CaptureSpan()
  public async attachLabels(data: {
    hostId: ObjectID;
    labelIds: Array<ObjectID>;
  }): Promise<void> {
    if (!data.labelIds || data.labelIds.length === 0) {
      return;
    }

    const cacheKey: string = data.hostId.toString();
    const fingerprint: string = fingerprintLabelIds(data.labelIds);
    const cached: string | null = await GlobalCache.getString(
      LABELS_APPLIED_CACHE_NAMESPACE,
      cacheKey,
    );
    if (cached === fingerprint) {
      return;
    }

    try {
      const hostIdStr: string = data.hostId.toString();
      const existingLabels: Array<Label> = await this.getRepository()
        .createQueryBuilder()
        .relation(Model, "labels")
        .of(hostIdStr)
        .loadMany();

      const existingIds: Set<string> = new Set();
      for (const lbl of existingLabels) {
        const idStr: string | undefined = lbl._id?.toString();
        if (idStr) {
          existingIds.add(idStr);
        }
      }

      const toAddIds: Array<string> = [];
      const seen: Set<string> = new Set();
      for (const id of data.labelIds) {
        const idStr: string = id.toString();
        if (existingIds.has(idStr) || seen.has(idStr)) {
          continue;
        }
        seen.add(idStr);
        toAddIds.push(idStr);
      }

      if (toAddIds.length > 0) {
        await this.getRepository()
          .createQueryBuilder()
          .relation(Model, "labels")
          .of(hostIdStr)
          .add(toAddIds);
      }

      await GlobalCache.setString(
        LABELS_APPLIED_CACHE_NAMESPACE,
        cacheKey,
        fingerprint,
        { expiresInSeconds: LABELS_APPLIED_CACHE_TTL_SECONDS },
      );
    } catch (err) {
      /*
       * A concurrent ingest worker may have inserted the same join
       * row between our loadMany and add. Best-effort — surface as
       * a warning so chronic failures show up in logs without
       * breaking ingest.
       */
      logger.warn(
        `HostService.attachLabels failed for host ${data.hostId.toString()}: ${
          err instanceof Error ? err.message : String(err)
        }`,
      );
    }
  }

  @CaptureSpan()
  public async markDisconnectedHosts(): Promise<void> {
    /*
     * Threshold must stay well above the 5-minute OTel ingest
     * maintenance fence (MAINTENANCE_FENCE_TTL_SECONDS in
     * OtelIngestBaseService) — lastSeenAt is legitimately up to
     * ~5 minutes stale during continuous telemetry, so a threshold
     * equal to the fence TTL flaps healthy resources. 15 minutes
     * gives 3x headroom.
     */
    /*
     * Measured in time OneUptime was receiving: a stretch when OneUptime
     * itself was down, starting up or catching up on its ingest queue is
     * not silence held against the resource (issue #2825). With no such
     * stretch this is exactly 15 minutes ago.
     */
    const silenceCutoff: Date = await ReceivingCoverage.getSilenceCutoff({
      silenceInMinutes: 15,
    });

    /*
     * Single conditional bulk UPDATE: removes the 1,000-row LIMIT_MAX ceiling
     * and N-query loop, and prevents a heartbeat arriving mid-sweep from being
     * overwritten to disconnected (#12030).
     */
    await this.getRepository().manager.query(
      `UPDATE "Host"
        SET "otelCollectorStatus" = 'disconnected',
          "updatedAt" = CURRENT_TIMESTAMP
        WHERE "otelCollectorStatus" = 'connected'
          AND "lastSeenAt" < $1
          AND "deletedAt" IS NULL`,
      [silenceCutoff],
    );
  }

  @CaptureSpan()
  public async getExpectedHostIdentifiers(data: {
    projectId: ObjectID;
    seenWithinMinutes: number;
  }): Promise<Array<string>> {
    /*
     * "Expected" hosts for per-host down-detection: non-archived hosts in
     * the project that reported within the recency window. Their canonical
     * hostIdentifier equals the metric's `resource.host.name` value (both
     * canonicalized at ingest), so the telemetry monitor can diff this set
     * against the hosts present in the current evaluation window and
     * synthesize a "no data" series for any that have gone silent — a
     * group-by-host query returns no row for a silent host, so absence is
     * otherwise invisible. See HostAbsenceSeries and
     * MonitorTelemetryMonitor.injectExpectedAbsentHostSeries.
     */
    const cutoff: Date = OneUptimeDate.addRemoveMinutes(
      OneUptimeDate.getCurrentDate(),
      -Math.abs(data.seenWithinMinutes),
    );

    const hosts: Array<Model> = await this.findBy({
      query: {
        projectId: data.projectId,
        lastSeenAt: QueryHelper.greaterThanEqualTo(cutoff),
      },
      select: {
        hostIdentifier: true,
        isArchived: true,
      },
      limit: LIMIT_MAX,
      skip: 0,
      props: {
        isRoot: true,
      },
    });

    const identifiers: Array<string> = [];
    for (const host of hosts) {
      // isArchived is nullable; treat null/undefined as not archived.
      if (host.isArchived) {
        continue;
      }
      if (host.hostIdentifier) {
        identifiers.push(canonicalizeEntityValue(host.hostIdentifier));
      }
    }
    return identifiers;
  }

  /**
   * Display name for this host, or an empty string when the row is
   * gone. Feed writers call this on a best-effort basis, so a missing row must
   * not throw and take the surrounding write down with it.
   */
  @CaptureSpan()
  public async getHostName(data: { hostId: ObjectID }): Promise<string> {
    const host: Model | null = await this.findOneById({
      id: data.hostId,
      select: {
        name: true,
      },
      props: {
        isRoot: true,
      },
    });

    return host?.name || "";
  }

  @CaptureSpan()
  public async getHostLinkInDashboard(
    projectId: ObjectID,
    hostId: ObjectID,
  ): Promise<URL> {
    const dashboardUrl: URL = await DatabaseConfig.getDashboardUrl();

    return URL.fromString(dashboardUrl.toString()).addRoute(
      `/${projectId.toString()}/host/${hostId.toString()}`,
    );
  }

  /**
   * "[Host prod-1](https://…)" - the form every feed item uses to
   * name the resource it is about.
   */
  @CaptureSpan()
  public async getHostMarkdownLink(
    projectId: ObjectID,
    hostId: ObjectID,
  ): Promise<MarkdownText> {
    const name: string = await this.getHostName({ hostId: hostId });
    const link: URL = await this.getHostLinkInDashboard(projectId, hostId);

    return mdText`[Host ${name}](${link.toString()})`;
  }

  private async writeHostCreatedFeed(
    createdItem: Model,
    onCreate: OnCreate<Model>,
  ): Promise<void> {
    const projectId: ObjectID | undefined = createdItem.projectId;
    const hostId: ObjectID | undefined = createdItem.id || undefined;

    if (!projectId || !hostId) {
      return;
    }

    /*
     * Ingest creates these rows with root props and no acting user; every
     * dashboard, API and Terraform create carries one. That is the whole
     * signal for "was this discovered automatically or added by a person".
     */
    const createdByUserId: ObjectID | undefined =
      createdItem.createdByUserId ||
      onCreate.createBy.props.userId ||
      undefined;

    const markdown: {
      feedInfoInMarkdown: string;
      moreInformationInMarkdown: string;
    } = await ResourceFeedUtil.getCreatedFeedMarkdown({
      resourceTypeName: "host",
      resourceMarkdownLink: await this.getHostMarkdownLink(projectId, hostId),
      projectId: projectId,
      createdByUserId: createdByUserId,
      identifierName: "Host identifier",
      identifierValue: createdItem.hostIdentifier,
      description: createdItem.description,
    });

    await HostFeedService.createHostFeedItem({
      hostId: hostId,
      projectId: projectId,
      hostFeedEventType: HostFeedEventType.HostCreated,
      displayColor: Green500,
      feedInfoInMarkdown: markdown.feedInfoInMarkdown,
      moreInformationInMarkdown: markdown.moreInformationInMarkdown,
      userId: createdByUserId,
    });
  }

  /*
   * Deleting a host settles its in-flight AI remediation rounds and removes its
   * resource AI agent — read before the delete, done after it for the hosts
   * actually deleted (ResourceAiDeleteCleanup, shared by every resource AI
   * agent's resource).
   */
  @CaptureSpan()
  protected override async onBeforeDelete(
    deleteBy: DeleteBy<Model>,
  ): Promise<OnDelete<Model>> {
    return {
      deleteBy,
      carryForward: await ResourceAiDeleteCleanup.beforeDelete({
        resourceType: AiResourceType.Host,
        service: this,
        deleteBy,
      }),
    };
  }

  @CaptureSpan()
  protected override async onDeleteSuccess(
    onDelete: OnDelete<Model>,
    deletedItemIds: Array<ObjectID>,
  ): Promise<OnDelete<Model>> {
    await ResourceAiDeleteCleanup.afterDelete({
      resourceType: AiResourceType.Host,
      onDelete,
      deletedItemIds,
    });

    /*
     * A managed host's collector that still runs asks for its config again:
     * its next poll finds the host gone, and files it anew.
     */
    for (const hostId of deletedItemIds) {
      await HostCollectorAgentCache.dropState(hostId.toString());
    }

    return onDelete;
  }

  /*
   * A create is held to the same AI access rules as an update, judged
   * against the never-configured defaults a new host starts from: an
   * unusable mode or allowlist is refused for every caller, and the
   * server-only aiAccess* columns for every caller but root (a master admin
   * included, whom the create column ACLs never check).
   */
  @CaptureSpan()
  protected override async onBeforeCreate(
    createBy: CreateBy<Model>,
  ): Promise<OnCreate<Model>> {
    await super.onBeforeCreate(createBy);

    ResourceAiAccessSettings.checkCreate({
      resourceType: AiResourceType.Host,
      createBy,
    });

    const hostCollectionCreateChange: HostCollectionWriteChange | null =
      await HostCollectionRules.checkCreate(createBy);

    // Named after its host name when nobody gave it a name.
    DiscoveredResourceCreate.fillName({ createBy, naming: HOST_NAMING });

    return {
      createBy,
      carryForward: hostCollectionCreateChange
        ? ({ hostCollectionCreateChange } as HostWriteCarryForward)
        : null,
    };
  }

  /*
   * A host that is already there - discovered from its telemetry or added
   * before - is refused by its host name, not as a clash of names.
   */
  @CaptureSpan()
  protected override async onBeforeCreateUniqueCheck(
    createBy: CreateBy<Model>,
  ): Promise<void> {
    await DiscoveredResourceCreate.refuseClash({
      service: this,
      createBy,
      naming: HOST_NAMING,
    });
  }

  /*
   * A host's host name - edited from the details card on its Settings page - is stored
   * without the spaces around it, and refused when another one of the
   * project already has it (DiscoveredResourceUpdate).
   */
  @CaptureSpan()
  protected override async onBeforeUpdateUniqueCheck(
    updateBy: UpdateBy<Model>,
  ): Promise<void> {
    await DiscoveredResourceUpdate.checkMatchColumn({
      service: this,
      updateBy,
      matchColumn: HOST_MATCH_COLUMN,
    });
  }

  /*
   * The column telemetry is matched on is held to one resource each by
   * checkMatchColumn above, in its own words: the generic check of an
   * update leaves it out (#10318).
   */
  protected override getUniqueColumnsCheckedOnUpdate(): ReadonlyArray<string> {
    return [HOST_MATCH_COLUMN.column];
  }

  /*
   * An operator's write of an AI access setting (the investigation switch, the
   * remediation mode, the command allowlist) is validated and checked against
   * who may make AI do more on this host — the rules every resource AI agent's
   * resource shares (ResourceAiAccessSettings).
   */
  @CaptureSpan()
  protected override async onBeforeUpdate(
    updateBy: UpdateBy<Model>,
  ): Promise<OnUpdate<Model>> {
    await super.onBeforeUpdate(updateBy);

    const aiCarryForward: ResourceAiAccessWriteCarryForward | null =
      await ResourceAiAccessSettings.checkUpdate({
        resourceType: AiResourceType.Host,
        service: this,
        updateBy,
      });

    let hostCollectionChanges: Array<HostCollectionWriteChange> | undefined =
      undefined;

    if (HostCollectionRules.hasProbeSettingWrite(updateBy.data)) {
      /*
       * The hosts the update writes - the ones its caller may write, read
       * and held to (findRowsAndHoldUpdateToThem) - so the hosts whose
       * probe settings are checked are the hosts written.
       */
      const savedHosts: Array<SavedHostCollectionState> =
        await this.findRowsAndHoldUpdateToThem(
          updateBy,
          HOST_COLLECTION_SAVED_SELECT as Select<Model>,
        );

      hostCollectionChanges = await HostCollectionRules.checkUpdate({
        updateBy,
        savedHosts,
      });
    }

    const carryForward:
      | (ResourceAiAccessWriteCarryForward & HostWriteCarryForward)
      | HostWriteCarryForward
      | ResourceAiAccessWriteCarryForward
      | null = hostCollectionChanges
      ? {
          ...(aiCarryForward || {}),
          hostCollectionChanges,
        }
      : aiCarryForward;

    return {
      updateBy,
      carryForward,
    };
  }

  @CaptureSpan()
  protected override async onUpdateSuccess(
    onUpdate: OnUpdate<Model>,
    updatedItemIds: Array<ObjectID>,
  ): Promise<OnUpdate<Model>> {
    /*
     * A change to what decides the config a managed host runs (its labels,
     * the config picked for it, Try again on a failed one) reaches the host
     * with its next poll, not a minute later: its cached state is dropped.
     */
    if (
      HOST_COLLECTOR_STATE_COLUMNS.some((column: string): boolean => {
        return (
          (onUpdate.updateBy.data as unknown as JSONObject)[column] !==
          undefined
        );
      })
    ) {
      for (const hostId of updatedItemIds) {
        await HostCollectorAgentCache.dropState(hostId.toString());
      }
    }

    this.writeHostUpdatedFeed(onUpdate, updatedItemIds).catch(
      (error: Error) => {
        logger.error(error);
      },
    );

    /*
     * An operator's AI access write: recorded on the feed, and the host marked
     * AI-configured.
     */
    await ResourceAiAccessSettings.afterUpdate({
      service: this,
      onUpdate,
      updatedItemIds,
      getResourceMarkdownLink: (
        projectId: ObjectID,
        hostId: ObjectID,
      ): Promise<MarkdownText> => {
        return this.getHostMarkdownLink(projectId, hostId);
      },
      createFeedItem: async (item: ResourceAiAccessFeedItem): Promise<void> => {
        await HostFeedService.createHostFeedItem({
          hostId: item.resourceId,
          projectId: item.projectId,
          hostFeedEventType: HostFeedEventType.HostUpdated,
          displayColor: item.displayColor,
          feedInfoInMarkdown: item.feedInfoInMarkdown,
          moreInformationInMarkdown: item.moreInformationInMarkdown,
          userId: item.userId,
        });
      },
    });

    const updateCarry: HostWriteCarryForward | null =
      (onUpdate.carryForward as HostWriteCarryForward | null) || null;

    if (
      updateCarry?.hostCollectionChanges &&
      updateCarry.hostCollectionChanges.length > 0
    ) {
      const updatedIdSet: Set<string> = new Set<string>(
        updatedItemIds.map((id: ObjectID): string => {
          return id.toString();
        }),
      );

      for (const change of updateCarry.hostCollectionChanges) {
        if (
          !change.hostId ||
          !updatedIdSet.has(change.hostId.toString()) ||
          !change.isProbeCollectionChanged
        ) {
          continue;
        }

        await this.updateColumnsByIdWithoutHooks({
          id: change.hostId,
          data: HostCollectionRules.buildPostUpdateServerFields(
            change,
          ) as never,
        });

        if (change.probeId) {
          ProbePendingWorkHints.markPendingWithoutWaiting(
            change.probeId,
            ProbePendingWorkFeature.HostCollection,
          );
        }
      }
    }

    return onUpdate;
  }

  private async writeHostUpdatedFeed(
    onUpdate: OnUpdate<Model>,
    updatedItemIds: Array<ObjectID>,
  ): Promise<void> {
    const updateData: JSONObject = onUpdate.updateBy
      .data as unknown as JSONObject;

    /*
     * Heartbeats update lastSeenAt / otelCollectorStatus / agentVersion and the
     * rollup counters constantly. Only the columns a person would recognise as
     * a change earn a feed item - see MEANINGFUL_UPDATE_COLUMNS.
     */
    const changedColumns: Array<string> =
      ResourceFeedUtil.getUpdatedColumnsWorthRecording(updateData);

    if (changedColumns.length === 0 || updatedItemIds.length === 0) {
      return;
    }

    const isArchiveChange: boolean =
      ResourceFeedUtil.isArchiveChange(updateData);
    const isArchived: boolean = Boolean(updateData["isArchived"]);
    const otherColumns: Array<string> = changedColumns.filter(
      (column: string) => {
        return column !== "isArchived";
      },
    );

    const updatedByUserId: ObjectID | undefined =
      onUpdate.updateBy.props.userId || undefined;

    for (const hostId of updatedItemIds) {
      const host: Model | null = await this.findOneById({
        id: hostId,
        select: {
          projectId: true,
        },
        props: {
          isRoot: true,
        },
      });

      const projectId: ObjectID | undefined = host?.projectId;

      if (!projectId) {
        continue;
      }

      const resourceMarkdownLink: MarkdownText = await this.getHostMarkdownLink(
        projectId,
        hostId,
      );

      if (isArchiveChange) {
        await HostFeedService.createHostFeedItem({
          hostId: hostId,
          projectId: projectId,
          hostFeedEventType: isArchived
            ? HostFeedEventType.HostArchived
            : HostFeedEventType.HostRestored,
          displayColor: isArchived ? Yellow500 : Blue500,
          feedInfoInMarkdown: isArchived
            ? mdText`🗄️ ${resourceMarkdownLink} was archived.`.toString()
            : mdText`♻️ ${resourceMarkdownLink} was restored from the archive.`.toString(),
          userId: updatedByUserId,
        });
      }

      if (otherColumns.length > 0) {
        const markdown: {
          feedInfoInMarkdown: string;
          moreInformationInMarkdown: string;
        } = ResourceFeedUtil.getUpdatedFeedMarkdown({
          resourceMarkdownLink: resourceMarkdownLink,
          columns: otherColumns,
        });

        await HostFeedService.createHostFeedItem({
          hostId: hostId,
          projectId: projectId,
          hostFeedEventType: HostFeedEventType.HostUpdated,
          displayColor: Gray500,
          feedInfoInMarkdown: markdown.feedInfoInMarkdown,
          moreInformationInMarkdown: markdown.moreInformationInMarkdown,
          userId: updatedByUserId,
        });
      }
    }
  }
}

function fingerprintLabelIds(labelIds: Array<ObjectID>): string {
  const sorted: Array<string> = labelIds
    .map((id: ObjectID) => {
      return id.toString();
    })
    .sort();
  return crypto.createHash("sha1").update(sorted.join(",")).digest("hex");
}

export default new Service();
