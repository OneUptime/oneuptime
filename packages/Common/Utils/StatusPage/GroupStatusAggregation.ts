import MonitorStatus from "../../Models/DatabaseModels/MonitorStatus";
import StatusPageGroup from "../../Models/DatabaseModels/StatusPageGroup";
import StatusPageResource from "../../Models/DatabaseModels/StatusPageResource";
import { Green } from "../../Types/BrandColors";
import Dictionary from "../../Types/Dictionary";
import ObjectID from "../../Types/ObjectID";
import StatusPageGroupStatusAggregation, {
  parseStatusPageGroupStatusAggregation,
  resolveOfflineThresholdPercent,
} from "../../Types/StatusPage/StatusPageGroupStatusAggregation";
import FrozenMonitorResources, {
  NotMonitoredResourceIds,
} from "./FrozenMonitorResources";
import StatusPageGroupTreeUtil, {
  StatusPageGroupTreeIndex,
  StatusPageGroupTreeNode,
} from "./GroupTree";

/*
 * Status aggregation for status page groups, nested group hierarchies, and
 * overall status page rollup.
 *
 * A status page group can roll up the statuses of its direct monitored
 * resources and direct monitored sub-groups in one of four ways:
 *
 *   - Worst Status (default): takes the worst (highest priority) status.
 *   - Partial Outage: shows the project's partial-outage / degraded status
 *     when some items are offline, and Offline only when all items are offline.
 *   - Threshold: shows Offline once at least offlineThresholdPercent (1-100)
 *     of items are offline, and the partial-outage status when fewer are.
 *   - Best Status: takes the healthiest (lowest priority) status, for
 *     redundant / active-active failover groups.
 *
 * Aggregation composes bottom-up through nested groups: each child group
 * first resolves its own status using its own aggregation rule, and its
 * parent then aggregates its direct resources together with each monitored
 * child group's resolved status. When every group uses Worst Status, this is
 * mathematically identical to flat max-priority rollup.
 */
export default class StatusPageGroupStatusAggregationUtil {
  private static createDefaultOperationalStatus(): MonitorStatus {
    const status: MonitorStatus = new MonitorStatus();
    status.name = "Operational";
    status.color = Green;
    status.isOperationalState = true;
    return status;
  }

  private static getStatusId(status: MonitorStatus): string {
    return (status._id?.toString() || status.id?.toString() || "").trim();
  }

  private static getGroupId(group: StatusPageGroup): string {
    return (group._id?.toString() || group.id?.toString() || "").trim();
  }

  private static getPriority(status: MonitorStatus): number {
    return typeof status.priority === "number" &&
      Number.isFinite(status.priority)
      ? status.priority
      : 0;
  }

  private static buildStatusIndexMap(
    monitorStatuses: Array<MonitorStatus>,
  ): Map<string, number> {
    const indexById: Map<string, number> = new Map<string, number>();

    monitorStatuses.forEach((status: MonitorStatus, index: number): void => {
      const id: string = this.getStatusId(status);
      if (id && !indexById.has(id)) {
        indexById.set(id, index);
      }
    });

    return indexById;
  }

  /*
   * Orders two monitor statuses from healthiest (negative) to worst (positive):
   * lower priority is healthier; ties fall back to position in monitorStatuses.
   */
  private static compareSeverity(
    a: MonitorStatus,
    b: MonitorStatus,
    indexById: Map<string, number>,
  ): number {
    const priorityA: number = this.getPriority(a);
    const priorityB: number = this.getPriority(b);

    if (priorityA !== priorityB) {
      return priorityA - priorityB;
    }

    const indexA: number = indexById.get(this.getStatusId(a)) ?? -1;
    const indexB: number = indexById.get(this.getStatusId(b)) ?? -1;

    return indexA - indexB;
  }

  private static getMinOfflinePriority(
    monitorStatuses: Array<MonitorStatus>,
  ): number | null {
    const markedOffline: Array<MonitorStatus> = monitorStatuses.filter(
      (status: MonitorStatus): boolean => {
        return Boolean(status.isOfflineState) && !status.isOperationalState;
      },
    );

    if (markedOffline.length > 0) {
      let minPriority: number = this.getPriority(markedOffline[0]!);
      for (const status of markedOffline) {
        const priority: number = this.getPriority(status);
        if (priority < minPriority) {
          minPriority = priority;
        }
      }
      return minPriority;
    }

    // Fallback for fixtures or payloads that do not carry isOfflineState.
    const namedOffline: Array<MonitorStatus> = monitorStatuses.filter(
      (status: MonitorStatus): boolean => {
        return (
          !status.isOperationalState &&
          (status.name || "").trim().toLowerCase() === "offline"
        );
      },
    );

    if (namedOffline.length > 0) {
      let minPriority: number = this.getPriority(namedOffline[0]!);
      for (const status of namedOffline) {
        const priority: number = this.getPriority(status);
        if (priority < minPriority) {
          minPriority = priority;
        }
      }
      return minPriority;
    }

    const nonOperational: Array<MonitorStatus> = monitorStatuses.filter(
      (status: MonitorStatus): boolean => {
        return !status.isOperationalState;
      },
    );

    if (nonOperational.length === 0) {
      return null;
    }

    let maxPriority: number = this.getPriority(nonOperational[0]!);
    for (const status of nonOperational) {
      const priority: number = this.getPriority(status);
      if (priority > maxPriority) {
        maxPriority = priority;
      }
    }

    return maxPriority;
  }

  public static isOfflineStatus(data: {
    status: MonitorStatus;
    monitorStatuses: Array<MonitorStatus>;
  }): boolean {
    if (data.status.isOperationalState) {
      return false;
    }

    if (data.status.isOfflineState) {
      return true;
    }

    const minOfflinePriority: number | null = this.getMinOfflinePriority(
      data.monitorStatuses,
    );

    if (minOfflinePriority === null) {
      return false;
    }

    return this.getPriority(data.status) >= minOfflinePriority;
  }

  /*
   * Resolves the project's intermediate status used when a group has a partial
   * outage (some items offline, below the group's offline threshold).
   *
   * OneUptime projects can customize monitor statuses freely (renaming,
   * translating, or adding statuses like "Maintenance" or "Partial Outage"),
   * so we look among active, non-operational, non-offline statuses strictly
   * below the offline priority:
   *   1. If there is only one such status (e.g. default "Degraded" or its
   *      translation), use it.
   *   2. If there are several, prefer an explicit "Partial Outage", then
   *      "Degraded", then the highest-priority non-maintenance intermediate
   *      status (so adding "Maintenance" never hijacks partial outages).
   *   3. If a project has no intermediate status at all (only Operational and
   *      Offline), return null so aggregation falls back cleanly to worst.
   */
  public static resolvePartialOutageStatus(data: {
    monitorStatuses: Array<MonitorStatus>;
  }): MonitorStatus | null {
    const minOfflinePriority: number | null = this.getMinOfflinePriority(
      data.monitorStatuses,
    );

    if (minOfflinePriority === null) {
      return null;
    }

    const indexById: Map<string, number> = this.buildStatusIndexMap(
      data.monitorStatuses,
    );

    const candidates: Array<MonitorStatus> = data.monitorStatuses.filter(
      (status: MonitorStatus): boolean => {
        if (status.isArchived || status.isOperationalState) {
          return false;
        }

        if (status.isOfflineState) {
          return false;
        }

        return this.getPriority(status) < minOfflinePriority;
      },
    );

    if (candidates.length === 0) {
      return null;
    }

    if (candidates.length === 1) {
      return candidates[0]!;
    }

    const byName: (target: string) => MonitorStatus | undefined = (
      target: string,
    ): MonitorStatus | undefined => {
      return candidates.find((status: MonitorStatus): boolean => {
        return (status.name || "").trim().toLowerCase() === target;
      });
    };

    const explicitPartialOutage: MonitorStatus | undefined =
      byName("partial outage");

    if (explicitPartialOutage) {
      return explicitPartialOutage;
    }

    const explicitDegraded: MonitorStatus | undefined = byName("degraded");

    if (explicitDegraded) {
      return explicitDegraded;
    }

    const nonMaintenance: Array<MonitorStatus> = candidates.filter(
      (status: MonitorStatus): boolean => {
        return !(status.name || "").toLowerCase().includes("maintenance");
      },
    );

    const pool: Array<MonitorStatus> =
      nonMaintenance.length > 0 ? nonMaintenance : candidates;

    let selected: MonitorStatus = pool[0]!;

    for (const candidate of pool) {
      if (this.compareSeverity(candidate, selected, indexById) > 0) {
        selected = candidate;
      }
    }

    return selected;
  }

  public static aggregateMonitorStatuses(data: {
    statuses: Array<MonitorStatus>;
    monitorStatuses: Array<MonitorStatus>;
    statusAggregation?: StatusPageGroupStatusAggregation | undefined;
    offlineThresholdPercent?: number | undefined;
  }): MonitorStatus {
    if (data.statuses.length === 0) {
      return this.createDefaultOperationalStatus();
    }

    const indexById: Map<string, number> = this.buildStatusIndexMap(
      data.monitorStatuses,
    );

    const method: StatusPageGroupStatusAggregation =
      parseStatusPageGroupStatusAggregation(data.statusAggregation);

    let worst: MonitorStatus = data.statuses[0]!;
    let best: MonitorStatus = data.statuses[0]!;

    for (let i: number = 1; i < data.statuses.length; i++) {
      const candidate: MonitorStatus = data.statuses[i]!;

      if (this.compareSeverity(candidate, worst, indexById) > 0) {
        worst = candidate;
      }

      if (this.compareSeverity(candidate, best, indexById) < 0) {
        best = candidate;
      }
    }

    if (method === StatusPageGroupStatusAggregation.WorstStatus) {
      return worst;
    }

    if (method === StatusPageGroupStatusAggregation.BestStatus) {
      return best;
    }

    const nonOfflineStatuses: Array<MonitorStatus> = [];
    let offlineCount: number = 0;

    for (const status of data.statuses) {
      if (
        this.isOfflineStatus({
          status: status,
          monitorStatuses: data.monitorStatuses,
        })
      ) {
        offlineCount += 1;
      } else {
        nonOfflineStatuses.push(status);
      }
    }

    if (offlineCount === 0) {
      return worst;
    }

    const thresholdPercent: number =
      method === StatusPageGroupStatusAggregation.PartialOutage
        ? 100
        : resolveOfflineThresholdPercent(data.offlineThresholdPercent);

    /*
     * Exact integer comparison (offlineCount / total >= threshold / 100) avoids
     * floating-point surprises such as 3 / 10 * 100 === 29.999999999999996.
     */
    if (offlineCount * 100 >= thresholdPercent * data.statuses.length) {
      return worst;
    }

    const partialStatus: MonitorStatus | null = this.resolvePartialOutageStatus(
      {
        monitorStatuses: data.monitorStatuses,
      },
    );

    if (!partialStatus) {
      return worst;
    }

    /*
     * Keep monotonicity: a partial outage never makes the group healthier than
     * the worst non-offline status already present inside it.
     */
    let downgraded: MonitorStatus = partialStatus;

    for (const nonOffline of nonOfflineStatuses) {
      if (this.compareSeverity(nonOffline, downgraded, indexById) > 0) {
        downgraded = nonOffline;
      }
    }

    return downgraded;
  }

  private static resolveResourceStatus(data: {
    resource: StatusPageResource;
    monitorStatusesById: Map<string, MonitorStatus>;
    monitorGroupCurrentStatuses: Dictionary<ObjectID>;
    defaultOperationalStatus: MonitorStatus | null;
  }): MonitorStatus | null {
    if (data.resource.monitor) {
      const statusId: string | undefined =
        data.resource.monitor.currentMonitorStatusId?.toString();

      if (statusId) {
        const matched: MonitorStatus | undefined =
          data.monitorStatusesById.get(statusId);
        if (matched) {
          return matched;
        }
      }

      return data.defaultOperationalStatus;
    }

    if (data.resource.monitorGroupId) {
      const statusId: string | undefined =
        data.monitorGroupCurrentStatuses[
          data.resource.monitorGroupId.toString()
        ]?.toString();

      if (statusId) {
        const matched: MonitorStatus | undefined =
          data.monitorStatusesById.get(statusId);
        if (matched) {
          return matched;
        }
      }

      // A monitor group missing from monitorGroupCurrentStatuses has no status.
      return null;
    }

    return null;
  }

  private static getDefaultOperationalStatus(
    monitorStatuses: Array<MonitorStatus>,
  ): MonitorStatus {
    const operational: MonitorStatus | undefined = monitorStatuses.find(
      (status: MonitorStatus): boolean => {
        return Boolean(status.isOperationalState);
      },
    );

    return (
      operational || monitorStatuses[0] || this.createDefaultOperationalStatus()
    );
  }

  /*
   * Computes the aggregated status of every group on a status page in one
   * bottom-up pass (O(groups + resources)). A group with no monitored
   * resources anywhere in its subtree maps to null so it does not dilute its
   * parent's aggregation or claim Operational with nothing monitored under it.
   */
  public static computeGroupStatuses(data: {
    statusPageGroups: Array<StatusPageGroup>;
    statusPageResources: Array<StatusPageResource>;
    monitorStatuses: Array<MonitorStatus>;
    monitorGroupCurrentStatuses: Dictionary<ObjectID>;
    statusPageGroupTreeIndex?: StatusPageGroupTreeIndex | undefined;
    notMonitoredResourceIds?: NotMonitoredResourceIds | undefined;
    /*
     * When true, a monitor resource with no matching currentMonitorStatusId
     * falls back to Operational (matching how the overview renders it). When
     * false (used by overall status calculation when a monitor has no status
     * set), it contributes nothing.
     */
    fallbackMissingMonitorStatusToOperational?: boolean | undefined;
  }): Map<string, MonitorStatus | null> {
    const index: StatusPageGroupTreeIndex =
      data.statusPageGroupTreeIndex ||
      StatusPageGroupTreeUtil.buildIndex({
        statusPageGroups: data.statusPageGroups,
      });

    const monitorStatusesById: Map<string, MonitorStatus> = new Map<
      string,
      MonitorStatus
    >();

    for (const status of data.monitorStatuses) {
      const id: string = this.getStatusId(status);
      if (id) {
        monitorStatusesById.set(id, status);
      }
    }

    const defaultOperationalStatus: MonitorStatus | null =
      data.fallbackMissingMonitorStatusToOperational === false
        ? null
        : this.getDefaultOperationalStatus(data.monitorStatuses);

    const notMonitored: NotMonitoredResourceIds =
      data.notMonitoredResourceIds || [];

    const directStatusesByGroupId: Map<string, Array<MonitorStatus>> = new Map<
      string,
      Array<MonitorStatus>
    >();

    for (const resource of data.statusPageResources) {
      const groupId: string | undefined =
        resource.statusPageGroupId?.toString();

      if (!groupId || !index.byId.has(groupId)) {
        continue;
      }

      if (
        FrozenMonitorResources.isMonitorArchived(resource) ||
        FrozenMonitorResources.isMonitoringOff(resource) ||
        FrozenMonitorResources.isNotMonitored(resource, notMonitored)
      ) {
        continue;
      }

      const resolved: MonitorStatus | null = this.resolveResourceStatus({
        resource: resource,
        monitorStatusesById: monitorStatusesById,
        monitorGroupCurrentStatuses: data.monitorGroupCurrentStatuses,
        defaultOperationalStatus: defaultOperationalStatus,
      });

      if (!resolved) {
        continue;
      }

      const bucket: Array<MonitorStatus> | undefined =
        directStatusesByGroupId.get(groupId);

      if (bucket) {
        bucket.push(resolved);
      } else {
        directStatusesByGroupId.set(groupId, [resolved]);
      }
    }

    const memo: Map<string, MonitorStatus | null> = new Map<
      string,
      MonitorStatus | null
    >();
    const visiting: Set<string> = new Set<string>();

    const compute: (groupId: string) => MonitorStatus | null = (
      groupId: string,
    ): MonitorStatus | null => {
      if (memo.has(groupId)) {
        return memo.get(groupId) ?? null;
      }

      const group: StatusPageGroup | undefined = index.byId.get(groupId);

      if (!group || visiting.has(groupId)) {
        return null;
      }

      visiting.add(groupId);

      const childStatuses: Array<MonitorStatus> = [
        ...(directStatusesByGroupId.get(groupId) || []),
      ];

      const childGroups: Array<StatusPageGroup> =
        index.childrenByParentId.get(groupId) || [];

      for (const childGroup of childGroups) {
        const childGroupId: string = this.getGroupId(childGroup);

        if (!childGroupId || visiting.has(childGroupId)) {
          continue;
        }

        const childStatus: MonitorStatus | null = compute(childGroupId);

        if (childStatus) {
          childStatuses.push(childStatus);
        }
      }

      visiting.delete(groupId);

      if (childStatuses.length === 0) {
        memo.set(groupId, null);
        return null;
      }

      const aggregated: MonitorStatus = this.aggregateMonitorStatuses({
        statuses: childStatuses,
        monitorStatuses: data.monitorStatuses,
        statusAggregation: group.statusAggregation,
        offlineThresholdPercent: group.offlineThresholdPercent,
      });

      memo.set(groupId, aggregated);
      return aggregated;
    };

    for (const group of data.statusPageGroups) {
      const groupId: string = this.getGroupId(group);
      if (groupId) {
        compute(groupId);
      }
    }

    return memo;
  }

  /*
   * Overall status of a status page: takes the worst status among its
   * top-level groups (each already aggregated by its own statusAggregation
   * rule, bottom-up across any nested sub-groups) and its ungrouped monitored
   * resources.
   *
   * When statusPageGroups is omitted or empty, or when every group uses Worst
   * Status, this matches the worst status across every monitored resource on
   * the page.
   */
  public static computeOverallMonitorStatus(data: {
    statusPageResources: Array<StatusPageResource>;
    monitorStatuses: Array<MonitorStatus>;
    monitorGroupCurrentStatuses: Dictionary<ObjectID>;
    statusPageGroups?: Array<StatusPageGroup> | undefined;
    notMonitoredResourceIds?: NotMonitoredResourceIds | undefined;
  }): MonitorStatus | null {
    const notMonitored: NotMonitoredResourceIds =
      data.notMonitoredResourceIds || [];

    const isNotMonitored: (resource: StatusPageResource) => boolean = (
      resource: StatusPageResource,
    ): boolean => {
      return (
        FrozenMonitorResources.isMonitoringOff(resource) ||
        FrozenMonitorResources.isNotMonitored(resource, notMonitored)
      );
    };

    if (
      data.statusPageResources.length > 0 &&
      data.statusPageResources.every(isNotMonitored)
    ) {
      return null;
    }

    if (data.monitorStatuses.length === 0) {
      return null;
    }

    const fallbackStatus: MonitorStatus = data.monitorStatuses[0]!;

    const monitorStatusesById: Map<string, MonitorStatus> = new Map<
      string,
      MonitorStatus
    >();

    for (const status of data.monitorStatuses) {
      const id: string = this.getStatusId(status);
      if (id) {
        monitorStatusesById.set(id, status);
      }
    }

    const statusPageGroups: Array<StatusPageGroup> =
      data.statusPageGroups || [];

    const topLevelStatuses: Array<MonitorStatus> = [];
    const referencedMonitorGroupIds: Set<string> = new Set<string>();

    if (statusPageGroups.length > 0) {
      const index: StatusPageGroupTreeIndex =
        StatusPageGroupTreeUtil.buildIndex({
          statusPageGroups: statusPageGroups,
        });

      const groupStatuses: Map<string, MonitorStatus | null> =
        this.computeGroupStatuses({
          statusPageGroups: statusPageGroups,
          statusPageResources: data.statusPageResources,
          monitorStatuses: data.monitorStatuses,
          monitorGroupCurrentStatuses: data.monitorGroupCurrentStatuses,
          statusPageGroupTreeIndex: index,
          notMonitoredResourceIds: notMonitored,
          fallbackMissingMonitorStatusToOperational: false,
        });

      const tree: Array<StatusPageGroupTreeNode> =
        StatusPageGroupTreeUtil.buildTree({
          statusPageGroups: statusPageGroups,
          index: index,
        });

      for (const rootNode of tree) {
        const rootId: string = this.getGroupId(rootNode.group);
        if (!rootId) {
          continue;
        }
        const rootStatus: MonitorStatus | null | undefined =
          groupStatuses.get(rootId);
        if (rootStatus) {
          topLevelStatuses.push(rootStatus);
        }
      }

      for (const resource of data.statusPageResources) {
        if (resource.monitorGroupId) {
          referencedMonitorGroupIds.add(resource.monitorGroupId.toString());
        }

        const groupId: string | undefined =
          resource.statusPageGroupId?.toString();

        // Already accounted for through its group tree above.
        if (groupId && index.byId.has(groupId)) {
          continue;
        }

        if (
          FrozenMonitorResources.isMonitorArchived(resource) ||
          isNotMonitored(resource)
        ) {
          continue;
        }

        const resolved: MonitorStatus | null = this.resolveResourceStatus({
          resource: resource,
          monitorStatusesById: monitorStatusesById,
          monitorGroupCurrentStatuses: data.monitorGroupCurrentStatuses,
          defaultOperationalStatus: null,
        });

        if (resolved) {
          topLevelStatuses.push(resolved);
        }
      }
    } else {
      for (const resource of data.statusPageResources) {
        if (resource.monitorGroupId) {
          referencedMonitorGroupIds.add(resource.monitorGroupId.toString());
        }

        if (
          FrozenMonitorResources.isMonitorArchived(resource) ||
          isNotMonitored(resource)
        ) {
          continue;
        }

        const resolved: MonitorStatus | null = this.resolveResourceStatus({
          resource: resource,
          monitorStatusesById: monitorStatusesById,
          monitorGroupCurrentStatuses: data.monitorGroupCurrentStatuses,
          defaultOperationalStatus: null,
        });

        if (resolved) {
          topLevelStatuses.push(resolved);
        }
      }
    }

    /*
     * Preserve compatibility with callers that supply monitorGroupCurrentStatuses
     * without matching StatusPageResource rows for those monitor groups.
     */
    for (const monitorGroupId of Object.keys(
      data.monitorGroupCurrentStatuses,
    )) {
      if (referencedMonitorGroupIds.has(monitorGroupId)) {
        continue;
      }

      const statusId: ObjectID | undefined =
        data.monitorGroupCurrentStatuses[monitorGroupId];

      if (!statusId) {
        continue;
      }

      const matched: MonitorStatus | undefined = monitorStatusesById.get(
        statusId.toString(),
      );

      if (matched) {
        topLevelStatuses.push(matched);
      }
    }

    if (topLevelStatuses.length === 0) {
      return fallbackStatus;
    }

    return this.aggregateMonitorStatuses({
      statuses: topLevelStatuses,
      monitorStatuses: data.monitorStatuses,
      statusAggregation: StatusPageGroupStatusAggregation.WorstStatus,
    });
  }
}
