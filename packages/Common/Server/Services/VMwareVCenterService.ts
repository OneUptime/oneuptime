import ProjectReferencesService, {
  ProjectReferenceWrite,
} from "./ProjectReferencesService";
import ProbePendingWorkHints from "../Utils/Probe/ProbePendingWorkHints";
import { ProbePendingWorkFeature } from "../../Types/Probe/ProbePendingWork";
import VMwareVCenterLabelRuleEngineService from "./VMwareVCenterLabelRuleEngineService";
import VMwareVCenterOwnerRuleEngineService from "./VMwareVCenterOwnerRuleEngineService";
import Model from "../../Models/DatabaseModels/VMwareVCenter";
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
import VMwareVCenterFeedService from "./VMwareVCenterFeedService";
import { VMwareVCenterFeedEventType } from "../../Models/DatabaseModels/VMwareVCenterFeed";
import ResourceFeedUtil from "../Utils/ResourceFeed/ResourceFeedUtil";
import { Blue500, Gray500, Green500, Yellow500 } from "../../Types/BrandColors";
import { JSONObject } from "../../Types/JSON";
import URL from "../../Types/API/URL";
import DatabaseConfig from "../DatabaseConfig";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import ReceivingCoverage from "../Utils/Telemetry/ReceivingCoverage";
import DiscoveredResourceUpdate, {
  MatchColumn,
  matchedOnName,
} from "../Utils/Telemetry/DiscoveredResourceUpdate";
import ResourceHeartbeat, {
  ResourceHeartbeatResult,
} from "../Utils/Telemetry/ResourceHeartbeat";
import ObjectID from "../../Types/ObjectID";
import QueryHelper from "../Types/Database/QueryHelper";
import OneUptimeDate from "../../Types/Date";
import GlobalCache from "../Infrastructure/GlobalCache";
import logger, { LogAttributes } from "../Utils/Logger";
import crypto from "crypto";
import { mdText, MarkdownText } from "../../Utils/Markdown/FeedMarkdown";
import VMwareVCenterConnection, {
  VMWARE_CONNECTION_SAVED_SELECT,
  VMwareConnectionChange,
} from "../Utils/VMware/VMwareVCenterConnection";
import VMwareProbeCollectionStore, {
  VMwareCollectionReportOutcome,
} from "../Utils/VMware/VMwareProbeCollectionStore";
import {
  VMwareCollectionJob,
  VMwareCollectionReport,
} from "../../Types/VMware/VMwareProbeCollection";
import Select from "../Types/Database/Select";

const LAST_SEEN_CACHE_NAMESPACE: string = "vmware-vcenter-last-seen";
const LAST_SEEN_THROTTLE_SECONDS: number = 60;

const LABELS_APPLIED_CACHE_NAMESPACE: string = "vmware-vcenter-labels-applied";
const LABELS_APPLIED_CACHE_TTL_SECONDS: number = 60;

/**
 * The snapshot columns the metrics ingest flush (and the fenced
 * autoDiscoverVMwareVCenter maintenance path) can refresh alongside the
 * liveness heartbeat. Every count is a whole-inventory rollup computed by
 * deriveVMwareVCenterSnapshotExtras; a key that is absent means "this batch
 * did not carry that kind of resource" and must leave the column alone.
 */
export interface VMwareVCenterLastSeenExtras {
  agentVersion?: string | undefined;
  datacenterCount?: number | undefined;
  clusterCount?: number | undefined;
  hostCount?: number | undefined;
  vmCount?: number | undefined;
  poweredOnVmCount?: number | undefined;
  datastoreCount?: number | undefined;
  resourcePoolCount?: number | undefined;
  datastoreCapacityBytes?: number | undefined;
  datastoreUsedBytes?: number | undefined;
}

/*
 * A vCenter is matched to its telemetry by its name (vmware.vcenter.name),
 * so a rename is held to the rules a new vCenter is: no spaces around
 * it, never blank, and never another vCenter's name
 * (DiscoveredResourceUpdate).
 */
const VMWARE_VCENTER_MATCH_COLUMN: MatchColumn = matchedOnName({
  resourceName: "vCenter",
});

/*
 * What VMwareVCenterService's write hooks hand on to their success hooks:
 * the AI access settings' carry (kept at the top level, where
 * ResourceAiAccessSettings reads it) and the collection settings changes.
 */
interface VMwareVCenterWriteCarryForward {
  vmwareConnectionChanges?: Array<VMwareConnectionChange> | undefined;
}

export class Service extends ProjectReferencesService<Model> {
  public constructor() {
    super(Model);
  }

  /*
   * The collection probe is checked by VMwareVCenterConnection: a probe of
   * the project's own - or, on a self-hosted install, one of the instance's
   * global probes - with another project's probe answered like one that does
   * not exist. The generic check would refuse every global probe.
   */
  protected override getRelationsCheckedByService(
    _write?: ProjectReferenceWrite,
  ): Array<string> {
    return ["collectionProbe"];
  }

  /*
   * Claim the vCenters a probe collects that are due, and hand them out
   * with their credentials (VMwareProbeCollectionStore).
   */
  public async claimForCollection(data: {
    probeId: ObjectID;
    runningVMwareVCenterIds: Array<string>;
    limit: number;
  }): Promise<Array<VMwareCollectionJob>> {
    return await VMwareProbeCollectionStore.claimDueVCenters(this, data);
  }

  // When this probe's next vCenter comes due, after a claim found none (#12300).
  public async getNextCollectionDueAt(data: {
    probeId: ObjectID;
    after: Date;
  }): Promise<Date | null> {
    return await VMwareProbeCollectionStore.getNextCollectionDueAt(this, data);
  }

  // Record what a probe found for a vCenter it collected.
  public async recordCollectionReport(data: {
    probeId: ObjectID;
    report: VMwareCollectionReport;
  }): Promise<VMwareCollectionReportOutcome> {
    return await VMwareProbeCollectionStore.recordCollectionReport(this, data);
  }

  /*
   * The server-only columns a collection settings write decides, written
   * after the save without hooks (see VMwareVCenterConnection.afterWrite).
   */
  private async writeConnectionServerColumns(write: {
    vmwareVCenterId: ObjectID;
    values: Record<string, unknown>;
    bumpSettingsVersion: boolean;
  }): Promise<void> {
    if (write.bumpSettingsVersion) {
      await this.atomicAddToColumnsByIdWithoutHooks({
        id: write.vmwareVCenterId,
        add: { collectionSettingsVersion: 1 },
        set: write.values as never,
      });
      return;
    }

    await this.updateColumnsByIdWithoutHooks({
      id: write.vmwareVCenterId,
      data: write.values as never,
    });
  }

  private async afterConnectionWrites(data: {
    changes: Array<VMwareConnectionChange>;
    userId?: ObjectID | undefined;
  }): Promise<void> {
    for (const change of data.changes) {
      await VMwareVCenterConnection.afterWrite({
        change: change,
        userId: data.userId,
        writeServerColumns: async (write: {
          vmwareVCenterId: ObjectID;
          values: Record<string, unknown>;
          bumpSettingsVersion: boolean;
        }): Promise<void> => {
          await this.writeConnectionServerColumns(write);
        },
      });
    }
  }

  @CaptureSpan()
  protected override async onBeforeUpdateUniqueCheck(
    updateBy: UpdateBy<Model>,
  ): Promise<void> {
    await DiscoveredResourceUpdate.checkMatchColumn({
      service: this,
      updateBy,
      matchColumn: VMWARE_VCENTER_MATCH_COLUMN,
    });
  }

  /*
   * The column telemetry is matched on is held to one resource each by
   * checkMatchColumn above, in its own words: the generic check of an
   * update leaves it out (#10318).
   */
  protected override getUniqueColumnsCheckedOnUpdate(): ReadonlyArray<string> {
    return [VMWARE_VCENTER_MATCH_COLUMN.column];
  }

  @CaptureSpan()
  protected override async onCreateSuccess(
    onCreate: OnCreate<Model>,
    createdItem: Model,
  ): Promise<Model> {
    /*
     * Rules run once, on creation only — exact parity with
     * KubernetesClusterService. Label engine first: it syncs the
     * in-memory labels so the owner engine can match rule-added labels.
     */
    if (createdItem.projectId && createdItem.id) {
      Promise.resolve()
        .then(async () => {
          await VMwareVCenterLabelRuleEngineService.applyRulesToVMwareVCenter(
            createdItem,
          );
        })
        .then(async () => {
          await VMwareVCenterOwnerRuleEngineService.applyRulesToVMwareVCenter(
            createdItem,
          );
        })
        .catch((error: Error) => {
          logger.error(
            `Error applying vCenter rules in VMwareVCenterService.onCreateSuccess: ${error}`,
            {
              projectId: createdItem.projectId?.toString(),
              vmwareVCenterId: createdItem.id?.toString(),
            } as LogAttributes,
          );
        });
    }
    /*
     * The overview page can say what this vCenter looks like now; only the
     * feed can say why it exists at all - whether a person added it or
     * ingest registered it the first time telemetry named it. Fire and
     * forget: a feed write must never fail the create it describes.
     */
    this.writeVMwareVCenterCreatedFeed(createdItem, onCreate).catch(
      (error: Error) => {
        logger.error(error);
      },
    );

    /*
     * A vCenter created for probe collection: whether its password is saved,
     * and that its probe collects it now (VMwareVCenterConnection).
     */
    const carryForward: VMwareVCenterWriteCarryForward | null =
      (onCreate.carryForward as VMwareVCenterWriteCarryForward | null) || null;

    if (createdItem.id && carryForward?.vmwareConnectionChanges?.length) {
      await this.afterConnectionWrites({
        changes: carryForward.vmwareConnectionChanges.map(
          (change: VMwareConnectionChange): VMwareConnectionChange => {
            return {
              ...change,
              vmwareVCenterId: createdItem.id!,
              // The created feed item already says how it is collected.
              feedLines: [],
            };
          },
        ),
        userId: onCreate.createBy.props.userId,
      });
    }

    /*
     * Once its columns are written: its probe polls for it within seconds,
     * not at its next fallback poll (#12300).
     */
    ProbePendingWorkHints.markPendingWithoutWaiting(
      createdItem.collectionProbeId,
      ProbePendingWorkFeature.VMware,
    );

    return createdItem;
  }

  @CaptureSpan()
  public async findOrCreateByName(data: {
    projectId: ObjectID;
    name: string;
  }): Promise<Model> {
    /*
     * A vCenter is keyed by the `vmware.vcenter.name` OTel resource
     * attribute, which the user configures on the VMware Agent
     * (VMWARE_VCENTER_NAME). Look it up case-insensitively: the unique
     * guard (checkUniqueColumnBy -> findWithSameText) compares
     * case-insensitively, so a case-sensitive lookup would miss an existing
     * row that differs only by case, then fail to create it — wedging
     * ingest for that vCenter. Unlike DockerHost.hostIdentifier (host.name
     * casing is unstable on Windows) the configured vCenter name's casing
     * is stable, so we preserve the user's casing on create instead of
     * canonicalizing to lowercase.
     */
    const name: string = data.name.trim();

    const existingVCenter: Model | null = await this.findOneBy({
      query: {
        projectId: data.projectId,
        name: QueryHelper.findWithSameText(name),
      },
      select: {
        _id: true,
        projectId: true,
        name: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (existingVCenter) {
      return existingVCenter;
    }

    try {
      // Create new vCenter
      const newVCenter: Model = new Model();
      newVCenter.projectId = data.projectId;
      newVCenter.name = name;
      newVCenter.otelCollectorStatus = "connected";
      newVCenter.lastSeenAt = OneUptimeDate.getCurrentDate();

      const createdVCenter: Model = await this.create({
        data: newVCenter,
        props: {
          isRoot: true,
        },
      });

      return createdVCenter;
    } catch {
      /*
       * Either two ingest workers raced to create the same vCenter, or a
       * vCenter with this name in a different case already existed and the
       * unique guard rejected the insert. Re-resolve case-insensitively so
       * the caller still gets the existing row instead of throwing.
       */
      const reFetchedVCenter: Model | null = await this.findOneBy({
        query: {
          projectId: data.projectId,
          name: QueryHelper.findWithSameText(name),
        },
        select: {
          _id: true,
          projectId: true,
          name: true,
        },
        props: {
          isRoot: true,
        },
      });

      if (reFetchedVCenter) {
        return reFetchedVCenter;
      }

      throw new Error("Failed to create or find vCenter: " + name);
    }
  }

  /*
   * Refresh lastSeenAt / connection status and (optionally) the
   * snapshot columns the list page renders. Count columns ride this
   * extras path with COALESCE-per-column semantics: a key that is
   * undefined is simply not written, so a partial batch (one that
   * carried no resource of that kind) never zeroes a count. The
   * 60-second extras fingerprint cache is the write throttle — the
   * steady state (identical snapshot every collection) costs one Redis
   * read per batch and at most one Postgres UPDATE per minute.
   *
   * Two callers share this throttle with DISJOINT extras shapes: the
   * metrics snapshot flush (inventory counts + datastore capacity, every
   * batch) and the fenced autoDiscoverVMwareVCenter maintenance path
   * (agentVersion only — the oneuptime.agent.version the shipped agent
   * config stamps). The
   * single fingerprint covers the whole extras object, so each alternation
   * between the two shapes busts the throttle: at most one extra Postgres
   * UPDATE per maintenance-fence window (~5 min), which is accepted. Do
   * NOT key the cache per-caller — that would let two callers each refresh
   * lastSeenAt under their own throttle and is not worth the complexity
   * for one UPDATE per 5 minutes.
   */
  @CaptureSpan()
  public async updateLastSeen(
    vcenterId: ObjectID,
    extra?: VMwareVCenterLastSeenExtras,
  ): Promise<ResourceHeartbeatResult> {
    const extrasFingerprint: string = crypto
      .createHash("sha1")
      .update(
        JSON.stringify({
          agentVersion: extra?.agentVersion ?? null,
          datacenterCount: extra?.datacenterCount ?? null,
          clusterCount: extra?.clusterCount ?? null,
          hostCount: extra?.hostCount ?? null,
          vmCount: extra?.vmCount ?? null,
          poweredOnVmCount: extra?.poweredOnVmCount ?? null,
          datastoreCount: extra?.datastoreCount ?? null,
          resourcePoolCount: extra?.resourcePoolCount ?? null,
          datastoreCapacityBytes: extra?.datastoreCapacityBytes ?? null,
          datastoreUsedBytes: extra?.datastoreUsedBytes ?? null,
        }),
      )
      .digest("hex");

    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const liveness: any = {
      lastSeenAt: OneUptimeDate.getCurrentDate(),
      otelCollectorStatus: "connected",
    };

    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const metadata: any = {};

    if (extra?.agentVersion) {
      metadata.agentVersion = extra.agentVersion;
    }
    /*
     * Counts and byte totals: 0 is a legitimate value (an empty datacenter,
     * every VM powered off) — gate on undefined, not falsiness.
     */
    if (extra?.datacenterCount !== undefined) {
      metadata.datacenterCount = extra.datacenterCount;
    }
    if (extra?.clusterCount !== undefined) {
      metadata.clusterCount = extra.clusterCount;
    }
    if (extra?.hostCount !== undefined) {
      metadata.hostCount = extra.hostCount;
    }
    if (extra?.vmCount !== undefined) {
      metadata.vmCount = extra.vmCount;
    }
    if (extra?.poweredOnVmCount !== undefined) {
      metadata.poweredOnVmCount = extra.poweredOnVmCount;
    }
    if (extra?.datastoreCount !== undefined) {
      metadata.datastoreCount = extra.datastoreCount;
    }
    if (extra?.resourcePoolCount !== undefined) {
      metadata.resourcePoolCount = extra.resourcePoolCount;
    }
    if (extra?.datastoreCapacityBytes !== undefined) {
      metadata.datastoreCapacityBytes = extra.datastoreCapacityBytes;
    }
    if (extra?.datastoreUsedBytes !== undefined) {
      metadata.datastoreUsedBytes = extra.datastoreUsedBytes;
    }

    /*
     * One gated, non-blocking heartbeat write. The gates, the fail-open /
     * fail-closed split and the liveness-only fallback all live in
     * ResourceHeartbeat — see there for why this row's throttle used to
     * provide no throttling at all.
     */
    return await ResourceHeartbeat.write({
      service: this,
      id: vcenterId,
      cacheNamespace: LAST_SEEN_CACHE_NAMESPACE,
      throttleInSeconds: LAST_SEEN_THROTTLE_SECONDS,
      liveness: liveness,
      metadata: metadata,
      fingerprint: extrasFingerprint,
      describe: `vcenter ${vcenterId.toString()}`,
    });
  }

  /**
   * Additively attach labels to a vCenter. Existing labels are never
   * removed — manual labels set via the UI survive ingest. The set of
   * labelIds passed in is fingerprinted and cached for 60s so the common
   * case (steady-state collector pushing the same label set every batch)
   * costs one in-memory lookup, not a join-table scan.
   */
  @CaptureSpan()
  public async attachLabels(data: {
    vmwareVCenterId: ObjectID;
    labelIds: Array<ObjectID>;
  }): Promise<void> {
    if (!data.labelIds || data.labelIds.length === 0) {
      return;
    }

    const cacheKey: string = data.vmwareVCenterId.toString();
    const fingerprint: string = fingerprintLabelIds(data.labelIds);
    const cached: string | null = await GlobalCache.getString(
      LABELS_APPLIED_CACHE_NAMESPACE,
      cacheKey,
    );
    if (cached === fingerprint) {
      return;
    }

    try {
      const vmwareVCenterIdStr: string = data.vmwareVCenterId.toString();
      const existingLabels: Array<Label> = await this.getRepository()
        .createQueryBuilder()
        .relation(Model, "labels")
        .of(vmwareVCenterIdStr)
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
          .of(vmwareVCenterIdStr)
          .add(toAddIds);
      }

      await GlobalCache.setString(
        LABELS_APPLIED_CACHE_NAMESPACE,
        cacheKey,
        fingerprint,
        { expiresInSeconds: LABELS_APPLIED_CACHE_TTL_SECONDS },
      );
    } catch (err) {
      logger.warn(
        `VMwareVCenterService.attachLabels failed for vCenter ${data.vmwareVCenterId.toString()}: ${
          err instanceof Error ? err.message : String(err)
        }`,
      );
    }
  }

  @CaptureSpan()
  public async markDisconnectedVCenters(): Promise<void> {
    /*
     * Threshold must stay well above the 5-minute OTel ingest
     * maintenance fence (MAINTENANCE_FENCE_TTL_SECONDS in
     * OtelIngestBaseService) — lastSeenAt is legitimately up to
     * ~5 minutes stale during continuous telemetry, so a threshold
     * equal to the fence TTL flaps healthy resources. 15 minutes
     * gives 3x headroom, and is also well above the receiver's default
     * 2-minute collection interval.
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
      `UPDATE "VMwareVCenter"
        SET "otelCollectorStatus" = 'disconnected',
          "updatedAt" = CURRENT_TIMESTAMP
        WHERE "otelCollectorStatus" = 'connected'
          AND "lastSeenAt" < $1
          AND "deletedAt" IS NULL`,
      [silenceCutoff],
    );
  }

  /**
   * Display name for this vCenter, or an empty string when the row is gone.
   * Feed writers call this on a best-effort basis, so a missing row must not
   * throw and take the surrounding write down with it.
   */
  @CaptureSpan()
  public async getVMwareVCenterName(data: {
    vmwareVCenterId: ObjectID;
  }): Promise<string> {
    const vmwareVCenter: Model | null = await this.findOneById({
      id: data.vmwareVCenterId,
      select: {
        name: true,
      },
      props: {
        isRoot: true,
      },
    });

    return vmwareVCenter?.name || "";
  }

  @CaptureSpan()
  public async getVMwareVCenterLinkInDashboard(
    projectId: ObjectID,
    vmwareVCenterId: ObjectID,
  ): Promise<URL> {
    const dashboardUrl: URL = await DatabaseConfig.getDashboardUrl();

    return URL.fromString(dashboardUrl.toString()).addRoute(
      `/${projectId.toString()}/vmware/${vmwareVCenterId.toString()}`,
    );
  }

  /**
   * "[vCenter vcsa-prod](https://…)" - the form every feed item uses to
   * name the resource it is about.
   */
  @CaptureSpan()
  public async getVMwareVCenterMarkdownLink(
    projectId: ObjectID,
    vmwareVCenterId: ObjectID,
  ): Promise<MarkdownText> {
    const name: string = await this.getVMwareVCenterName({
      vmwareVCenterId: vmwareVCenterId,
    });
    const link: URL = await this.getVMwareVCenterLinkInDashboard(
      projectId,
      vmwareVCenterId,
    );

    return mdText`[vCenter ${name}](${link.toString()})`;
  }

  private async writeVMwareVCenterCreatedFeed(
    createdItem: Model,
    onCreate: OnCreate<Model>,
  ): Promise<void> {
    const projectId: ObjectID | undefined = createdItem.projectId;
    const vmwareVCenterId: ObjectID | undefined = createdItem.id || undefined;

    if (!projectId || !vmwareVCenterId) {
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
      resourceTypeName: "vCenter",
      resourceMarkdownLink: await this.getVMwareVCenterMarkdownLink(
        projectId,
        vmwareVCenterId,
      ),
      projectId: projectId,
      createdByUserId: createdByUserId,
      description: createdItem.description,
    });

    await VMwareVCenterFeedService.createVMwareVCenterFeedItem({
      vmwareVCenterId: vmwareVCenterId,
      projectId: projectId,
      vmwareVCenterFeedEventType:
        VMwareVCenterFeedEventType.VMwareVCenterCreated,
      displayColor: Green500,
      feedInfoInMarkdown: markdown.feedInfoInMarkdown,
      moreInformationInMarkdown: markdown.moreInformationInMarkdown,
      userId: createdByUserId,
    });
  }

  /*
   * Deleting a vCenter settles its in-flight AI remediation rounds and removes
   * its resource AI agent — read before the delete, done after it for the
   * vCenters actually deleted (ResourceAiDeleteCleanup, shared by every
   * resource AI agent's resource).
   */
  @CaptureSpan()
  protected override async onBeforeDelete(
    deleteBy: DeleteBy<Model>,
  ): Promise<OnDelete<Model>> {
    return {
      deleteBy,
      carryForward: await ResourceAiDeleteCleanup.beforeDelete({
        resourceType: AiResourceType.VMwareVCenter,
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
      resourceType: AiResourceType.VMwareVCenter,
      onDelete,
      deletedItemIds,
    });

    return onDelete;
  }

  /*
   * A create is held to the same AI access rules as an update, judged
   * against the never-configured defaults a new vCenter starts from: an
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
      resourceType: AiResourceType.VMwareVCenter,
      createBy,
    });

    // Probe collection settings, checked and normalized in place.
    const connectionChange: VMwareConnectionChange | null =
      await VMwareVCenterConnection.prepareCreate(createBy);

    // Nothing to carry for a vCenter that names no collection setting.
    const carryForward: VMwareVCenterWriteCarryForward | null = connectionChange
      ? { vmwareConnectionChanges: [connectionChange] }
      : null;

    return { createBy, carryForward: carryForward };
  }

  /*
   * An operator's write of an AI access setting (the investigation switch, the
   * remediation mode, the command allowlist) is validated and checked against
   * who may make AI do more on this vCenter — the rules every resource AI
   * agent's resource shares (ResourceAiAccessSettings).
   */
  @CaptureSpan()
  protected override async onBeforeUpdate(
    updateBy: UpdateBy<Model>,
  ): Promise<OnUpdate<Model>> {
    await super.onBeforeUpdate(updateBy);

    const aiAccessCarryForward: ResourceAiAccessWriteCarryForward | null =
      await ResourceAiAccessSettings.checkUpdate({
        resourceType: AiResourceType.VMwareVCenter,
        service: this,
        updateBy,
      });

    /*
     * Probe collection settings: checked against the row they change (the
     * saved password is bound to its address, probe and certificate), and
     * normalized in place.
     */
    let vmwareConnectionChanges: Array<VMwareConnectionChange> = [];

    if (
      VMwareVCenterConnection.isConnectionWrite(
        updateBy.data as unknown as Record<string, unknown>,
      )
    ) {
      const saved: Array<Model> = await this.findRowsAndHoldUpdateToThem(
        updateBy,
        VMWARE_CONNECTION_SAVED_SELECT as Select<Model>,
      );

      vmwareConnectionChanges = await VMwareVCenterConnection.prepareUpdate({
        updateBy: updateBy,
        saved: saved.map((row: Model) => {
          return {
            _id: row._id?.toString(),
            projectId: row.projectId,
            collectionMethod: row.collectionMethod,
            vcenterUrl: row.vcenterUrl,
            vcenterUsername: row.vcenterUsername,
            isVCenterPasswordSet: row.isVCenterPasswordSet,
            collectionProbeId: row.collectionProbeId,
            trustedCertificateFingerprint: row.trustedCertificateFingerprint,
            presentedCertificate: row.presentedCertificate,
          };
        }),
      });
    }

    /*
     * The AI access carry stays at the top level, where
     * ResourceAiAccessSettings.afterUpdate looks for it - exactly as it was
     * when the write changes no collection setting.
     */
    if (vmwareConnectionChanges.length === 0) {
      return { updateBy, carryForward: aiAccessCarryForward };
    }

    return {
      updateBy,
      carryForward: {
        ...(aiAccessCarryForward || {}),
        vmwareConnectionChanges: vmwareConnectionChanges,
      },
    };
  }

  @CaptureSpan()
  protected override async onUpdateSuccess(
    onUpdate: OnUpdate<Model>,
    updatedItemIds: Array<ObjectID>,
  ): Promise<OnUpdate<Model>> {
    this.writeVMwareVCenterUpdatedFeed(onUpdate, updatedItemIds).catch(
      (error: Error) => {
        logger.error(error);
      },
    );

    // Probe collection settings: what only the server writes, and the feed.
    const connectionCarryForward: VMwareVCenterWriteCarryForward | null =
      (onUpdate.carryForward as VMwareVCenterWriteCarryForward | null) || null;

    if (connectionCarryForward?.vmwareConnectionChanges?.length) {
      const updatedIds: Set<string> = new Set(
        updatedItemIds.map((id: ObjectID): string => {
          return id.toString();
        }),
      );

      const changes: Array<VMwareConnectionChange> =
        connectionCarryForward.vmwareConnectionChanges.filter(
          (change: VMwareConnectionChange): boolean => {
            return (
              Boolean(change.vmwareVCenterId) &&
              updatedIds.has(change.vmwareVCenterId!.toString())
            );
          },
        );

      await this.afterConnectionWrites({
        changes: changes,
        userId: onUpdate.updateBy.props.userId,
      });

      /*
       * A vCenter the write made due at once (VMwareVCenterConnection.
       * afterWrite) waits on the probe that collects it now, and that probe
       * is told within seconds, not at its fallback poll: one it was moved
       * to may hold no hint of it at all (#12511).
       */
      await this.markProbesPendingOf(
        changes
          .filter((change: VMwareConnectionChange): boolean => {
            return change.isConnectionChanged && !change.isSwitchedToAgent;
          })
          .map((change: VMwareConnectionChange): ObjectID => {
            return change.vmwareVCenterId!;
          }),
      );
    }

    /*
     * An operator's AI access write: recorded on the feed, and the vCenter
     * marked AI-configured.
     */
    await ResourceAiAccessSettings.afterUpdate({
      service: this,
      onUpdate,
      updatedItemIds,
      getResourceMarkdownLink: (
        projectId: ObjectID,
        vmwareVCenterId: ObjectID,
      ): Promise<MarkdownText> => {
        return this.getVMwareVCenterMarkdownLink(projectId, vmwareVCenterId);
      },
      createFeedItem: async (item: ResourceAiAccessFeedItem): Promise<void> => {
        await VMwareVCenterFeedService.createVMwareVCenterFeedItem({
          vmwareVCenterId: item.resourceId,
          projectId: item.projectId,
          vmwareVCenterFeedEventType:
            VMwareVCenterFeedEventType.VMwareVCenterUpdated,
          displayColor: item.displayColor,
          feedInfoInMarkdown: item.feedInfoInMarkdown,
          moreInformationInMarkdown: item.moreInformationInMarkdown,
          userId: item.userId,
        });
      },
    });

    return onUpdate;
  }

  private async writeVMwareVCenterUpdatedFeed(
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

    for (const vmwareVCenterId of updatedItemIds) {
      const vmwareVCenter: Model | null = await this.findOneById({
        id: vmwareVCenterId,
        select: {
          projectId: true,
        },
        props: {
          isRoot: true,
        },
      });

      const projectId: ObjectID | undefined = vmwareVCenter?.projectId;

      if (!projectId) {
        continue;
      }

      const resourceMarkdownLink: MarkdownText =
        await this.getVMwareVCenterMarkdownLink(projectId, vmwareVCenterId);

      if (isArchiveChange) {
        await VMwareVCenterFeedService.createVMwareVCenterFeedItem({
          vmwareVCenterId: vmwareVCenterId,
          projectId: projectId,
          vmwareVCenterFeedEventType: isArchived
            ? VMwareVCenterFeedEventType.VMwareVCenterArchived
            : VMwareVCenterFeedEventType.VMwareVCenterRestored,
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

        await VMwareVCenterFeedService.createVMwareVCenterFeedItem({
          vmwareVCenterId: vmwareVCenterId,
          projectId: projectId,
          vmwareVCenterFeedEventType:
            VMwareVCenterFeedEventType.VMwareVCenterUpdated,
          displayColor: Gray500,
          feedInfoInMarkdown: markdown.feedInfoInMarkdown,
          moreInformationInMarkdown: markdown.moreInformationInMarkdown,
          userId: updatedByUserId,
        });
      }
    }
  }

  // Marks the vCenter work of the probes these vCenters are on now pending.
  private async markProbesPendingOf(
    vmwareVCenterIds: Array<ObjectID>,
  ): Promise<void> {
    if (vmwareVCenterIds.length === 0) {
      return;
    }

    await ProbePendingWorkHints.markProbesPending({
      features: [ProbePendingWorkFeature.VMware],
      readProbeIds: async (): Promise<Array<ObjectID | undefined>> => {
        const vCenters: Array<Model> = await this.findBy({
          query: {
            _id: QueryHelper.any(vmwareVCenterIds),
          },
          select: {
            collectionProbeId: true,
          },
          limit: vmwareVCenterIds.length,
          skip: 0,
          props: {
            isRoot: true,
          },
        });

        return vCenters.map((vCenter: Model): ObjectID | undefined => {
          return vCenter.collectionProbeId;
        });
      },
    });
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
