import Monitor from "../../../Models/DatabaseModels/Monitor";
import MonitorStatus from "../../../Models/DatabaseModels/MonitorStatus";
import StatusPageGroup from "../../../Models/DatabaseModels/StatusPageGroup";
import StatusPageResource from "../../../Models/DatabaseModels/StatusPageResource";
import { Green, Orange, Red, Yellow } from "../../../Types/BrandColors";
import Color from "../../../Types/Color";
import Dictionary from "../../../Types/Dictionary";
import ObjectID from "../../../Types/ObjectID";
import StatusPageGroupStatusAggregation from "../../../Types/StatusPage/StatusPageGroupStatusAggregation";
import StatusPageGroupStatusAggregationUtil from "../../../Utils/StatusPage/GroupStatusAggregation";
import StatusPageResourceUptimeUtil from "../../../Utils/StatusPage/ResourceUptime";
import { describe, expect, test } from "@jest/globals";

function makeStatus(data: {
  name: string;
  priority: number;
  color?: Color | undefined;
  isOperationalState?: boolean | undefined;
  isOfflineState?: boolean | undefined;
  isArchived?: boolean | undefined;
}): MonitorStatus {
  const status: MonitorStatus = new MonitorStatus();
  status._id = ObjectID.generate().toString();
  status.name = data.name;
  status.priority = data.priority;
  status.color = data.color || Green;
  status.isOperationalState = data.isOperationalState === true;
  status.isOfflineState = data.isOfflineState === true;
  if (data.isArchived !== undefined) {
    status.isArchived = data.isArchived;
  }
  return status;
}

const OPERATIONAL: MonitorStatus = makeStatus({
  name: "Operational",
  priority: 1,
  color: Green,
  isOperationalState: true,
});
const DEGRADED: MonitorStatus = makeStatus({
  name: "Degraded",
  priority: 2,
  color: Yellow,
});
const OFFLINE: MonitorStatus = makeStatus({
  name: "Offline",
  priority: 3,
  color: Red,
  isOfflineState: true,
});

const DEFAULT_STATUSES: Array<MonitorStatus> = [OPERATIONAL, DEGRADED, OFFLINE];

function makeGroup(data: {
  name: string;
  parent?: StatusPageGroup | undefined;
  statusAggregation?: StatusPageGroupStatusAggregation | undefined;
  offlineThresholdPercent?: number | undefined;
  order?: number | undefined;
}): StatusPageGroup {
  const group: StatusPageGroup = new StatusPageGroup();
  group._id = ObjectID.generate().toString();
  group.name = data.name;
  group.order = data.order ?? 1;
  if (data.parent) {
    group.parentStatusPageGroupId = new ObjectID(data.parent._id!);
  }
  if (data.statusAggregation !== undefined) {
    group.statusAggregation = data.statusAggregation;
  }
  if (data.offlineThresholdPercent !== undefined) {
    group.offlineThresholdPercent = data.offlineThresholdPercent;
  }
  return group;
}

function makeMonitorResource(data: {
  status: MonitorStatus;
  group?: StatusPageGroup | undefined;
  isMonitoringOff?: boolean | undefined;
  isArchived?: boolean | undefined;
}): StatusPageResource {
  const monitor: Monitor = new Monitor();
  monitor._id = ObjectID.generate().toString();
  monitor.currentMonitorStatusId = new ObjectID(data.status._id!);
  if (data.isMonitoringOff !== undefined) {
    monitor.disableActiveMonitoring = data.isMonitoringOff;
  }
  if (data.isArchived !== undefined) {
    monitor.isArchived = data.isArchived;
  }

  const resource: StatusPageResource = new StatusPageResource();
  resource._id = ObjectID.generate().toString();
  resource.monitorId = new ObjectID(monitor._id);
  resource.monitor = monitor;
  if (data.group) {
    resource.statusPageGroupId = new ObjectID(data.group._id!);
  }
  return resource;
}

function makeMonitorGroupResource(data: {
  monitorGroupId: ObjectID;
  group?: StatusPageGroup | undefined;
}): StatusPageResource {
  const resource: StatusPageResource = new StatusPageResource();
  resource._id = ObjectID.generate().toString();
  resource.monitorGroupId = data.monitorGroupId;
  if (data.group) {
    resource.statusPageGroupId = new ObjectID(data.group._id!);
  }
  return resource;
}

describe("StatusPageGroupStatusAggregationUtil", () => {
  describe("isOfflineStatus", () => {
    test("uses isOfflineState and treats statuses at or above offline priority as offline", () => {
      const majorOutage: MonitorStatus = makeStatus({
        name: "Major Outage",
        priority: 4,
        color: Red,
      });
      const statuses: Array<MonitorStatus> = [
        OPERATIONAL,
        DEGRADED,
        OFFLINE,
        majorOutage,
      ];

      expect(
        StatusPageGroupStatusAggregationUtil.isOfflineStatus({
          status: OPERATIONAL,
          monitorStatuses: statuses,
        }),
      ).toBe(false);
      expect(
        StatusPageGroupStatusAggregationUtil.isOfflineStatus({
          status: DEGRADED,
          monitorStatuses: statuses,
        }),
      ).toBe(false);
      expect(
        StatusPageGroupStatusAggregationUtil.isOfflineStatus({
          status: OFFLINE,
          monitorStatuses: statuses,
        }),
      ).toBe(true);
      expect(
        StatusPageGroupStatusAggregationUtil.isOfflineStatus({
          status: majorOutage,
          monitorStatuses: statuses,
        }),
      ).toBe(true);
    });

    test("falls back to name 'Offline' and then highest non-operational priority when isOfflineState is absent", () => {
      const op: MonitorStatus = makeStatus({
        name: "Operational",
        priority: 1,
        isOperationalState: true,
      });
      const deg: MonitorStatus = makeStatus({
        name: "Degraded",
        priority: 2,
      });
      const off: MonitorStatus = makeStatus({
        name: "Offline",
        priority: 3,
      });

      expect(
        StatusPageGroupStatusAggregationUtil.isOfflineStatus({
          status: deg,
          monitorStatuses: [op, deg, off],
        }),
      ).toBe(false);
      expect(
        StatusPageGroupStatusAggregationUtil.isOfflineStatus({
          status: off,
          monitorStatuses: [op, deg, off],
        }),
      ).toBe(true);

      const translatedDown: MonitorStatus = makeStatus({
        name: "Ausfall",
        priority: 3,
      });
      const translatedWarn: MonitorStatus = makeStatus({
        name: "Beeintraechtigt",
        priority: 2,
      });

      expect(
        StatusPageGroupStatusAggregationUtil.isOfflineStatus({
          status: translatedWarn,
          monitorStatuses: [op, translatedWarn, translatedDown],
        }),
      ).toBe(false);
      expect(
        StatusPageGroupStatusAggregationUtil.isOfflineStatus({
          status: translatedDown,
          monitorStatuses: [op, translatedWarn, translatedDown],
        }),
      ).toBe(true);
    });
  });

  describe("resolvePartialOutageStatus", () => {
    test("returns Degraded in a standard 3-status project", () => {
      const resolved: MonitorStatus | null =
        StatusPageGroupStatusAggregationUtil.resolvePartialOutageStatus({
          monitorStatuses: DEFAULT_STATUSES,
        });

      expect(resolved?.name).toBe("Degraded");
    });

    test("returns the single custom/localized intermediate status when only one exists", () => {
      const op: MonitorStatus = makeStatus({
        name: "Betriebsbereit",
        priority: 1,
        isOperationalState: true,
      });
      const warn: MonitorStatus = makeStatus({
        name: "Eingeschraenkt",
        priority: 2,
      });
      const down: MonitorStatus = makeStatus({
        name: "Ausfall",
        priority: 3,
        isOfflineState: true,
      });

      expect(
        StatusPageGroupStatusAggregationUtil.resolvePartialOutageStatus({
          monitorStatuses: [op, warn, down],
        })?.name,
      ).toBe("Eingeschraenkt");
    });

    test("prefers Partial Outage over Degraded when both exist", () => {
      const partialOutage: MonitorStatus = makeStatus({
        name: "Partial Outage",
        priority: 2,
        color: Orange,
      });
      const degraded: MonitorStatus = makeStatus({
        name: "Degraded",
        priority: 3,
        color: Yellow,
      });
      const offline: MonitorStatus = makeStatus({
        name: "Offline",
        priority: 4,
        color: Red,
        isOfflineState: true,
      });

      expect(
        StatusPageGroupStatusAggregationUtil.resolvePartialOutageStatus({
          monitorStatuses: [OPERATIONAL, partialOutage, degraded, offline],
        })?.name,
      ).toBe("Partial Outage");
    });

    test("prefers Degraded over Maintenance even if Maintenance has higher priority", () => {
      const degraded: MonitorStatus = makeStatus({
        name: "Degraded",
        priority: 2,
        color: Yellow,
      });
      const maintenance: MonitorStatus = makeStatus({
        name: "Maintenance",
        priority: 3,
        color: Orange,
      });
      const offline: MonitorStatus = makeStatus({
        name: "Offline",
        priority: 4,
        color: Red,
        isOfflineState: true,
      });

      expect(
        StatusPageGroupStatusAggregationUtil.resolvePartialOutageStatus({
          monitorStatuses: [OPERATIONAL, degraded, maintenance, offline],
        })?.name,
      ).toBe("Degraded");
    });

    test("skips Maintenance and archived intermediate statuses when picking custom statuses", () => {
      const minorIssue: MonitorStatus = makeStatus({
        name: "Minor Issue",
        priority: 2,
      });
      const archivedPartial: MonitorStatus = makeStatus({
        name: "Partial Outage",
        priority: 3,
        isArchived: true,
      });
      const maintenance: MonitorStatus = makeStatus({
        name: "Scheduled Maintenance",
        priority: 4,
      });
      const offline: MonitorStatus = makeStatus({
        name: "Offline",
        priority: 5,
        isOfflineState: true,
      });

      expect(
        StatusPageGroupStatusAggregationUtil.resolvePartialOutageStatus({
          monitorStatuses: [
            OPERATIONAL,
            minorIssue,
            archivedPartial,
            maintenance,
            offline,
          ],
        })?.name,
      ).toBe("Minor Issue");
    });

    test("returns null in a 2-status project with no intermediate status", () => {
      expect(
        StatusPageGroupStatusAggregationUtil.resolvePartialOutageStatus({
          monitorStatuses: [OPERATIONAL, OFFLINE],
        }),
      ).toBeNull();
    });
  });

  describe("aggregateMonitorStatuses", () => {
    test("defaults to Operational for an empty list", () => {
      const result: MonitorStatus =
        StatusPageGroupStatusAggregationUtil.aggregateMonitorStatuses({
          statuses: [],
          monitorStatuses: DEFAULT_STATUSES,
          statusAggregation: StatusPageGroupStatusAggregation.PartialOutage,
        });

      expect(result.name).toBe("Operational");
      expect(result.isOperationalState).toBe(true);
    });

    test("WorstStatus (and omitted mode) returns the highest-priority status", () => {
      expect(
        StatusPageGroupStatusAggregationUtil.aggregateMonitorStatuses({
          statuses: [OPERATIONAL, DEGRADED, OFFLINE],
          monitorStatuses: DEFAULT_STATUSES,
          statusAggregation: StatusPageGroupStatusAggregation.WorstStatus,
        }).name,
      ).toBe("Offline");

      expect(
        StatusPageGroupStatusAggregationUtil.aggregateMonitorStatuses({
          statuses: [OPERATIONAL, DEGRADED],
          monitorStatuses: DEFAULT_STATUSES,
        }).name,
      ).toBe("Degraded");
    });

    test("BestStatus returns the healthiest (lowest-priority) status", () => {
      expect(
        StatusPageGroupStatusAggregationUtil.aggregateMonitorStatuses({
          statuses: [OFFLINE, OFFLINE, OPERATIONAL],
          monitorStatuses: DEFAULT_STATUSES,
          statusAggregation: StatusPageGroupStatusAggregation.BestStatus,
        }).name,
      ).toBe("Operational");

      expect(
        StatusPageGroupStatusAggregationUtil.aggregateMonitorStatuses({
          statuses: [OFFLINE, DEGRADED],
          monitorStatuses: DEFAULT_STATUSES,
          statusAggregation: StatusPageGroupStatusAggregation.BestStatus,
        }).name,
      ).toBe("Degraded");

      expect(
        StatusPageGroupStatusAggregationUtil.aggregateMonitorStatuses({
          statuses: [OFFLINE, OFFLINE],
          monitorStatuses: DEFAULT_STATUSES,
          statusAggregation: StatusPageGroupStatusAggregation.BestStatus,
        }).name,
      ).toBe("Offline");
    });

    test("PartialOutage reports Degraded when some are offline and Offline only when all are offline", () => {
      // None offline
      expect(
        StatusPageGroupStatusAggregationUtil.aggregateMonitorStatuses({
          statuses: [OPERATIONAL, OPERATIONAL],
          monitorStatuses: DEFAULT_STATUSES,
          statusAggregation: StatusPageGroupStatusAggregation.PartialOutage,
        }).name,
      ).toBe("Operational");

      expect(
        StatusPageGroupStatusAggregationUtil.aggregateMonitorStatuses({
          statuses: [OPERATIONAL, DEGRADED],
          monitorStatuses: DEFAULT_STATUSES,
          statusAggregation: StatusPageGroupStatusAggregation.PartialOutage,
        }).name,
      ).toBe("Degraded");

      // Some offline
      expect(
        StatusPageGroupStatusAggregationUtil.aggregateMonitorStatuses({
          statuses: [OPERATIONAL, OFFLINE],
          monitorStatuses: DEFAULT_STATUSES,
          statusAggregation: StatusPageGroupStatusAggregation.PartialOutage,
        }).name,
      ).toBe("Degraded");

      expect(
        StatusPageGroupStatusAggregationUtil.aggregateMonitorStatuses({
          statuses: [DEGRADED, OFFLINE],
          monitorStatuses: DEFAULT_STATUSES,
          statusAggregation: StatusPageGroupStatusAggregation.PartialOutage,
        }).name,
      ).toBe("Degraded");

      // All offline
      expect(
        StatusPageGroupStatusAggregationUtil.aggregateMonitorStatuses({
          statuses: [OFFLINE, OFFLINE],
          monitorStatuses: DEFAULT_STATUSES,
          statusAggregation: StatusPageGroupStatusAggregation.PartialOutage,
        }).name,
      ).toBe("Offline");
    });

    test("PartialOutage preserves monotonicity when a non-offline status is worse than the resolved partial status", () => {
      const degraded: MonitorStatus = makeStatus({
        name: "Degraded",
        priority: 2,
      });
      const severe: MonitorStatus = makeStatus({
        name: "Severe Degradation",
        priority: 3,
      });
      const offline: MonitorStatus = makeStatus({
        name: "Offline",
        priority: 4,
        isOfflineState: true,
      });

      expect(
        StatusPageGroupStatusAggregationUtil.aggregateMonitorStatuses({
          statuses: [severe, offline],
          monitorStatuses: [OPERATIONAL, degraded, severe, offline],
          statusAggregation: StatusPageGroupStatusAggregation.PartialOutage,
        }).name,
      ).toBe("Severe Degradation");
    });

    test("PartialOutage falls back cleanly to Offline when the project has no intermediate status", () => {
      expect(
        StatusPageGroupStatusAggregationUtil.aggregateMonitorStatuses({
          statuses: [OPERATIONAL, OFFLINE],
          monitorStatuses: [OPERATIONAL, OFFLINE],
          statusAggregation: StatusPageGroupStatusAggregation.PartialOutage,
        }).name,
      ).toBe("Offline");
    });

    test("Threshold uses exact integer math across boundary ratios", () => {
      // 3/10 offline: exact 30% must trigger at 30%, NOT trigger at 31%.
      const threeOfTen: Array<MonitorStatus> = [
        OFFLINE,
        OFFLINE,
        OFFLINE,
        OPERATIONAL,
        OPERATIONAL,
        OPERATIONAL,
        OPERATIONAL,
        OPERATIONAL,
        OPERATIONAL,
        OPERATIONAL,
      ];

      expect(
        StatusPageGroupStatusAggregationUtil.aggregateMonitorStatuses({
          statuses: threeOfTen,
          monitorStatuses: DEFAULT_STATUSES,
          statusAggregation: StatusPageGroupStatusAggregation.Threshold,
          offlineThresholdPercent: 30,
        }).name,
      ).toBe("Offline");

      expect(
        StatusPageGroupStatusAggregationUtil.aggregateMonitorStatuses({
          statuses: threeOfTen,
          monitorStatuses: DEFAULT_STATUSES,
          statusAggregation: StatusPageGroupStatusAggregation.Threshold,
          offlineThresholdPercent: 31,
        }).name,
      ).toBe("Degraded");

      // 1/3 offline: 33.33% triggers at 33%, stays Degraded at 34% and default 50%.
      const oneOfThree: Array<MonitorStatus> = [
        OFFLINE,
        OPERATIONAL,
        OPERATIONAL,
      ];
      expect(
        StatusPageGroupStatusAggregationUtil.aggregateMonitorStatuses({
          statuses: oneOfThree,
          monitorStatuses: DEFAULT_STATUSES,
          statusAggregation: StatusPageGroupStatusAggregation.Threshold,
          offlineThresholdPercent: 33,
        }).name,
      ).toBe("Offline");

      expect(
        StatusPageGroupStatusAggregationUtil.aggregateMonitorStatuses({
          statuses: oneOfThree,
          monitorStatuses: DEFAULT_STATUSES,
          statusAggregation: StatusPageGroupStatusAggregation.Threshold,
          offlineThresholdPercent: 34,
        }).name,
      ).toBe("Degraded");

      expect(
        StatusPageGroupStatusAggregationUtil.aggregateMonitorStatuses({
          statuses: oneOfThree,
          monitorStatuses: DEFAULT_STATUSES,
          statusAggregation: StatusPageGroupStatusAggregation.Threshold,
        }).name,
      ).toBe("Degraded");

      // 2/3 offline at default 50% -> Offline.
      expect(
        StatusPageGroupStatusAggregationUtil.aggregateMonitorStatuses({
          statuses: [OFFLINE, OFFLINE, OPERATIONAL],
          monitorStatuses: DEFAULT_STATUSES,
          statusAggregation: StatusPageGroupStatusAggregation.Threshold,
        }).name,
      ).toBe("Offline");

      // Threshold 1%: even 1 of 100 offline triggers Offline.
      const oneOfHundred: Array<MonitorStatus> = [
        OFFLINE,
        ...Array<MonitorStatus>(99).fill(OPERATIONAL),
      ];
      expect(
        StatusPageGroupStatusAggregationUtil.aggregateMonitorStatuses({
          statuses: oneOfHundred,
          monitorStatuses: DEFAULT_STATUSES,
          statusAggregation: StatusPageGroupStatusAggregation.Threshold,
          offlineThresholdPercent: 1,
        }).name,
      ).toBe("Offline");

      // Threshold 100%: 99 of 100 stays Degraded, 100 of 100 triggers Offline.
      const ninetyNineOfHundred: Array<MonitorStatus> = [
        ...Array<MonitorStatus>(99).fill(OFFLINE),
        OPERATIONAL,
      ];
      expect(
        StatusPageGroupStatusAggregationUtil.aggregateMonitorStatuses({
          statuses: ninetyNineOfHundred,
          monitorStatuses: DEFAULT_STATUSES,
          statusAggregation: StatusPageGroupStatusAggregation.Threshold,
          offlineThresholdPercent: 100,
        }).name,
      ).toBe("Degraded");

      // Zero offline with Degraded stays Degraded, never escalates to Offline.
      expect(
        StatusPageGroupStatusAggregationUtil.aggregateMonitorStatuses({
          statuses: [DEGRADED, DEGRADED],
          monitorStatuses: DEFAULT_STATUSES,
          statusAggregation: StatusPageGroupStatusAggregation.Threshold,
          offlineThresholdPercent: 1,
        }).name,
      ).toBe("Degraded");
    });
  });

  describe("computeGroupStatuses (bottom-up hierarchical rollup)", () => {
    test("rolls up nested groups bottom-up using each group's own aggregation rule", () => {
      /*
       * Region (Partial Outage)
       *   ├── Redundant Ingress (Best Status): 1 Offline + 1 Operational -> Operational
       *   └── Payments Cluster (Worst Status): 1 Offline + 1 Operational -> Offline
       * Region sees [Operational, Offline] -> Partial Outage -> Degraded!
       */
      const region: StatusPageGroup = makeGroup({
        name: "Region",
        statusAggregation: StatusPageGroupStatusAggregation.PartialOutage,
      });
      const ingress: StatusPageGroup = makeGroup({
        name: "Redundant Ingress",
        parent: region,
        statusAggregation: StatusPageGroupStatusAggregation.BestStatus,
      });
      const payments: StatusPageGroup = makeGroup({
        name: "Payments Cluster",
        parent: region,
        statusAggregation: StatusPageGroupStatusAggregation.WorstStatus,
      });

      const resources: Array<StatusPageResource> = [
        makeMonitorResource({ status: OFFLINE, group: ingress }),
        makeMonitorResource({ status: OPERATIONAL, group: ingress }),
        makeMonitorResource({ status: OFFLINE, group: payments }),
        makeMonitorResource({ status: OPERATIONAL, group: payments }),
      ];

      const groups: Array<StatusPageGroup> = [region, ingress, payments];

      const statuses: Map<string, MonitorStatus | null> =
        StatusPageGroupStatusAggregationUtil.computeGroupStatuses({
          statusPageGroups: groups,
          statusPageResources: resources,
          monitorStatuses: DEFAULT_STATUSES,
          monitorGroupCurrentStatuses: {},
        });

      expect(statuses.get(ingress._id!)?.name).toBe("Operational");
      expect(statuses.get(payments._id!)?.name).toBe("Offline");
      expect(statuses.get(region._id!)?.name).toBe("Degraded");

      // ResourceUptimeUtil delegates cleanly to the exact same rollup.
      expect(
        StatusPageResourceUptimeUtil.getCurrentStatusPageGroupStatus({
          statusPageGroup: region,
          monitorStatusTimelines: [],
          statusPageResources: resources,
          monitorStatuses: DEFAULT_STATUSES,
          monitorGroupCurrentStatuses: {},
          allStatusPageGroups: groups,
        }).name,
      ).toBe("Degraded");
    });

    test("composes critical and non-critical resources cleanly via nested groups", () => {
      /*
       * Platform (Worst Status)
       *   ├── Core Auth (Worst Status): critical — any outage makes Platform Offline
       *   └── Optional Integrations (Partial Outage): partial outage only makes Platform Degraded
       */
      const platform: StatusPageGroup = makeGroup({
        name: "Platform",
        statusAggregation: StatusPageGroupStatusAggregation.WorstStatus,
      });
      const coreAuth: StatusPageGroup = makeGroup({
        name: "Core Auth",
        parent: platform,
        statusAggregation: StatusPageGroupStatusAggregation.WorstStatus,
      });
      const optionalIntegrations: StatusPageGroup = makeGroup({
        name: "Optional Integrations",
        parent: platform,
        statusAggregation: StatusPageGroupStatusAggregation.PartialOutage,
      });

      // Scenario 1: one optional integration offline, core auth operational -> Platform is Degraded.
      const scenarioOneResources: Array<StatusPageResource> = [
        makeMonitorResource({ status: OPERATIONAL, group: coreAuth }),
        makeMonitorResource({
          status: OFFLINE,
          group: optionalIntegrations,
        }),
        makeMonitorResource({
          status: OPERATIONAL,
          group: optionalIntegrations,
        }),
      ];

      const scenarioOne: Map<string, MonitorStatus | null> =
        StatusPageGroupStatusAggregationUtil.computeGroupStatuses({
          statusPageGroups: [platform, coreAuth, optionalIntegrations],
          statusPageResources: scenarioOneResources,
          monitorStatuses: DEFAULT_STATUSES,
          monitorGroupCurrentStatuses: {},
        });

      expect(scenarioOne.get(coreAuth._id!)?.name).toBe("Operational");
      expect(scenarioOne.get(optionalIntegrations._id!)?.name).toBe("Degraded");
      expect(scenarioOne.get(platform._id!)?.name).toBe("Degraded");

      // Scenario 2: core auth offline -> Platform immediately escalates to Offline.
      const scenarioTwoResources: Array<StatusPageResource> = [
        makeMonitorResource({ status: OFFLINE, group: coreAuth }),
        makeMonitorResource({
          status: OPERATIONAL,
          group: optionalIntegrations,
        }),
        makeMonitorResource({
          status: OPERATIONAL,
          group: optionalIntegrations,
        }),
      ];

      const scenarioTwo: Map<string, MonitorStatus | null> =
        StatusPageGroupStatusAggregationUtil.computeGroupStatuses({
          statusPageGroups: [platform, coreAuth, optionalIntegrations],
          statusPageResources: scenarioTwoResources,
          monitorStatuses: DEFAULT_STATUSES,
          monitorGroupCurrentStatuses: {},
        });

      expect(scenarioTwo.get(platform._id!)?.name).toBe("Offline");
    });

    test("empty, archived, and not-monitored sub-groups map to null and do not dilute parent offline ratios", () => {
      const parent: StatusPageGroup = makeGroup({
        name: "Parent",
        statusAggregation: StatusPageGroupStatusAggregation.PartialOutage,
      });
      const emptyChild: StatusPageGroup = makeGroup({
        name: "Empty Child",
        parent: parent,
      });
      const offChild: StatusPageGroup = makeGroup({
        name: "Off Child",
        parent: parent,
      });

      const directOffline: StatusPageResource = makeMonitorResource({
        status: OFFLINE,
        group: parent,
      });
      const archivedInParent: StatusPageResource = makeMonitorResource({
        status: OPERATIONAL,
        group: parent,
        isArchived: true,
      });
      const monitoringOffInChild: StatusPageResource = makeMonitorResource({
        status: OPERATIONAL,
        group: offChild,
        isMonitoringOff: true,
      });

      const statuses: Map<string, MonitorStatus | null> =
        StatusPageGroupStatusAggregationUtil.computeGroupStatuses({
          statusPageGroups: [parent, emptyChild, offChild],
          statusPageResources: [
            directOffline,
            archivedInParent,
            monitoringOffInChild,
          ],
          monitorStatuses: DEFAULT_STATUSES,
          monitorGroupCurrentStatuses: {},
        });

      expect(statuses.get(emptyChild._id!)).toBeNull();
      expect(statuses.get(offChild._id!)).toBeNull();
      // Only 1 monitored item exists in Parent and it is Offline -> 1/1 -> Offline (not diluted to Degraded!).
      expect(statuses.get(parent._id!)?.name).toBe("Offline");
    });

    test("handles monitor-group resources and cycles without looping", () => {
      const monitorGroupId: ObjectID = ObjectID.generate();
      const groupA: StatusPageGroup = makeGroup({
        name: "Cycle A",
        statusAggregation: StatusPageGroupStatusAggregation.PartialOutage,
      });
      const groupB: StatusPageGroup = makeGroup({
        name: "Cycle B",
        parent: groupA,
      });
      // Introduce a corrupted cycle: A -> B -> A.
      groupA.parentStatusPageGroupId = new ObjectID(groupB._id!);

      const mgResource: StatusPageResource = makeMonitorGroupResource({
        monitorGroupId: monitorGroupId,
        group: groupA,
      });
      const mResource: StatusPageResource = makeMonitorResource({
        status: OPERATIONAL,
        group: groupB,
      });

      const monitorGroupCurrentStatuses: Dictionary<ObjectID> = {
        [monitorGroupId.toString()]: new ObjectID(OFFLINE._id!),
      };

      const statuses: Map<string, MonitorStatus | null> =
        StatusPageGroupStatusAggregationUtil.computeGroupStatuses({
          statusPageGroups: [groupA, groupB],
          statusPageResources: [mgResource, mResource],
          monitorStatuses: DEFAULT_STATUSES,
          monitorGroupCurrentStatuses: monitorGroupCurrentStatuses,
        });

      expect(statuses.get(groupA._id!)?.name).toBe("Degraded");
      expect(statuses.get(groupB._id!)?.name).toBe("Operational");
    });
  });

  describe("computeOverallMonitorStatus", () => {
    test("honours PartialOutage, Threshold, and BestStatus groups in overall status", () => {
      const partialGroup: StatusPageGroup = makeGroup({
        name: "API Nodes",
        statusAggregation: StatusPageGroupStatusAggregation.PartialOutage,
      });

      const partialOverall: MonitorStatus | null =
        StatusPageGroupStatusAggregationUtil.computeOverallMonitorStatus({
          statusPageGroups: [partialGroup],
          statusPageResources: [
            makeMonitorResource({ status: OFFLINE, group: partialGroup }),
            makeMonitorResource({ status: OPERATIONAL, group: partialGroup }),
          ],
          monitorStatuses: DEFAULT_STATUSES,
          monitorGroupCurrentStatuses: {},
        });
      expect(partialOverall?.name).toBe("Degraded");

      const redundantGroup: StatusPageGroup = makeGroup({
        name: "Active-Active DB",
        statusAggregation: StatusPageGroupStatusAggregation.BestStatus,
      });
      const bestOverall: MonitorStatus | null =
        StatusPageGroupStatusAggregationUtil.computeOverallMonitorStatus({
          statusPageGroups: [redundantGroup],
          statusPageResources: [
            makeMonitorResource({ status: OFFLINE, group: redundantGroup }),
            makeMonitorResource({
              status: OPERATIONAL,
              group: redundantGroup,
            }),
          ],
          monitorStatuses: DEFAULT_STATUSES,
          monitorGroupCurrentStatuses: {},
        });
      expect(bestOverall?.name).toBe("Operational");

      const thresholdGroup: StatusPageGroup = makeGroup({
        name: "Regional Fleet",
        statusAggregation: StatusPageGroupStatusAggregation.Threshold,
        offlineThresholdPercent: 60,
      });
      const belowThreshold: MonitorStatus | null =
        StatusPageGroupStatusAggregationUtil.computeOverallMonitorStatus({
          statusPageGroups: [thresholdGroup],
          statusPageResources: [
            makeMonitorResource({ status: OFFLINE, group: thresholdGroup }),
            makeMonitorResource({ status: OPERATIONAL, group: thresholdGroup }),
          ],
          monitorStatuses: DEFAULT_STATUSES,
          monitorGroupCurrentStatuses: {},
        });
      expect(belowThreshold?.name).toBe("Degraded");

      const atOrAboveThreshold: MonitorStatus | null =
        StatusPageGroupStatusAggregationUtil.computeOverallMonitorStatus({
          statusPageGroups: [thresholdGroup],
          statusPageResources: [
            makeMonitorResource({ status: OFFLINE, group: thresholdGroup }),
            makeMonitorResource({ status: OFFLINE, group: thresholdGroup }),
            makeMonitorResource({ status: OPERATIONAL, group: thresholdGroup }),
          ],
          monitorStatuses: DEFAULT_STATUSES,
          monitorGroupCurrentStatuses: {},
        });
      expect(atOrAboveThreshold?.name).toBe("Offline");
    });

    test("takes worst across top-level groups and ungrouped resources", () => {
      const redundantGroup: StatusPageGroup = makeGroup({
        name: "Failover Pool",
        statusAggregation: StatusPageGroupStatusAggregation.BestStatus,
      });

      const result: MonitorStatus | null =
        StatusPageGroupStatusAggregationUtil.computeOverallMonitorStatus({
          statusPageGroups: [redundantGroup],
          statusPageResources: [
            makeMonitorResource({ status: OFFLINE, group: redundantGroup }),
            makeMonitorResource({
              status: OPERATIONAL,
              group: redundantGroup,
            }),
            // Ungrouped offline monitor still turns overall status Offline.
            makeMonitorResource({ status: OFFLINE }),
          ],
          monitorStatuses: DEFAULT_STATUSES,
          monitorGroupCurrentStatuses: {},
        });

      expect(result?.name).toBe("Offline");
    });

    test("returns null when all resources are not monitored", () => {
      const group: StatusPageGroup = makeGroup({
        name: "Paused",
        statusAggregation: StatusPageGroupStatusAggregation.PartialOutage,
      });
      const paused: StatusPageResource = makeMonitorResource({
        status: OFFLINE,
        group: group,
        isMonitoringOff: true,
      });

      expect(
        StatusPageGroupStatusAggregationUtil.computeOverallMonitorStatus({
          statusPageGroups: [group],
          statusPageResources: [paused],
          monitorStatuses: DEFAULT_STATUSES,
          monitorGroupCurrentStatuses: {},
          notMonitoredResourceIds: [paused._id!],
        }),
      ).toBeNull();
    });
  });
});
