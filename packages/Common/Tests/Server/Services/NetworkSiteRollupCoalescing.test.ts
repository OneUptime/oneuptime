import Queue from "../../../Server/Infrastructure/Queue";
import Redis, { ClientType } from "../../../Server/Infrastructure/Redis";
import AlertService from "../../../Server/Services/AlertService";
import AlertSeverityService from "../../../Server/Services/AlertSeverityService";
import AlertStateTimelineService from "../../../Server/Services/AlertStateTimelineService";
import MonitorService from "../../../Server/Services/MonitorService";
import MonitorStatusService from "../../../Server/Services/MonitorStatusService";
import NetworkDeviceService from "../../../Server/Services/NetworkDeviceService";
import NetworkSiteOwnerUserService from "../../../Server/Services/NetworkSiteOwnerUserService";
import NetworkSiteService, {
  SiteRollupRun,
} from "../../../Server/Services/NetworkSiteService";
import NetworkSiteStatusTimelineService from "../../../Server/Services/NetworkSiteStatusTimelineService";
import JobDeadline from "../../../Server/Utils/JobDeadline";
import logger from "../../../Server/Utils/Logger";
import { DeviceHealthGroup } from "../../../Server/Utils/NetworkDevice/DeviceHealthAggregation";
import NetworkSiteMaintenanceSuppression from "../../../Server/Utils/NetworkSite/NetworkSiteMaintenanceSuppression";
import NetworkSiteRollupQueue, {
  NETWORK_SITE_ROLLUP_JOB,
} from "../../../Server/Utils/NetworkSite/NetworkSiteRollupQueue";
import Alert from "../../../Models/DatabaseModels/Alert";
import AlertStateTimeline from "../../../Models/DatabaseModels/AlertStateTimeline";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import MonitorStatus from "../../../Models/DatabaseModels/MonitorStatus";
import NetworkDevice from "../../../Models/DatabaseModels/NetworkDevice";
import NetworkSite from "../../../Models/DatabaseModels/NetworkSite";
import NetworkSiteStatusTimeline from "../../../Models/DatabaseModels/NetworkSiteStatusTimeline";
import LIMIT_MAX from "../../../Types/Database/LimitMax";
import Dictionary from "../../../Types/Dictionary";
import { JSONObject } from "../../../Types/JSON";
import MonitorType from "../../../Types/Monitor/MonitorType";
import NetworkDeviceMonitoringMethod from "../../../Types/NetworkDevice/NetworkDeviceMonitoringMethod";
import { SiteHealthRollupPolicy } from "../../../Types/NetworkSite/SiteHealthRollupPolicy";
import ObjectID from "../../../Types/ObjectID";
import DeduplicatedQueueInMemory, {
  AddJobOptionsInMemory,
  QueuedJobInMemory,
} from "../TestingUtils/DeduplicatedQueueInMemory";
import FakeSiteRollupRedis from "../TestingUtils/Redis/FakeSiteRollupRedis";
import { SeededRandom, seededRandom } from "../../Helpers/SeededRandom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  it,
  jest,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

/*
 * A BURST OF MONITOR STATUS CHANGES ROLLS EACH NETWORK SITE UP ONCE, AND
 * LEAVES EVERY SITE AS THE STATUS CHANGES ONE BY ONE DID (#12355).
 *
 * A monitor's status change stamps its network devices, and used to roll
 * their sites up there and then: the site and every site above it, a whole
 * rollup each, for every status change. Now it marks the sites due, and the
 * project's rollup job rolls each due site and each site above them up once
 * (NetworkSiteRollupQueue, NetworkSiteService.recomputeDueRollups).
 *
 * Pinned here, against an in-memory estate - a root, two regions, four
 * markets, twelve stores of two monitor-backed devices each - that the real
 * services read and write through their data-layer seams, with the real
 * rollup engine (recomputeRollupForSite), its timeline and its alerts:
 *
 *   - a status change rolls no site up itself: it stamps its device, marks
 *     the site due, and queues the project's one job;
 *   - a burst rolls each affected site up once - its store, its market, its
 *     region and the root - however many of their devices changed;
 *   - statuses, timeline rows and alerts come out exactly as rolling up
 *     each status change as it came made them, maintenance included;
 *   - after any order of status changes - bursts, flaps, a change landing
 *     while the job rolls a site up - every site ends at the status its
 *     devices give it, with one open timeline row and at most one open
 *     alert;
 *   - a job out of time leaves the rest due and the next job rolls them up,
 *     a site that fails leaves the others rolled up, and without Valkey the
 *     status change rolls its sites up itself, each once.
 *
 * Valkey is an in-memory stand-in (FakeSiteRollupRedis) and BullMQ's
 * deduplication an in-memory model (DeduplicatedQueueInMemory);
 * NetworkSiteRollupQueueValkey.test.ts runs the queue on both for real.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "12355ccc-0000-4000-8000-000000000001",
);

// Deterministic ids, a group per kind of row.
function uuid(group: number, index: number): string {
  return `12355ccc-${String(group).padStart(4, "0")}-4000-8000-${String(
    index,
  ).padStart(12, "0")}`;
}

const OPERATIONAL_STATUS_ID: string = uuid(4, 1);
const DEGRADED_STATUS_ID: string = uuid(4, 2);
const OFFLINE_STATUS_ID: string = uuid(4, 3);
const SEVERITY_ID: string = uuid(6, 1);
const RESOLVED_STATE_ID: string = uuid(6, 2);
const OPEN_STATE_ID: string = uuid(6, 3);

const STATUSES: Array<{
  id: string;
  name: string;
  priority: number;
  isOperationalState: boolean;
  isOfflineState: boolean;
}> = [
  {
    id: OPERATIONAL_STATUS_ID,
    name: "Operational",
    priority: 1,
    isOperationalState: true,
    isOfflineState: false,
  },
  {
    id: DEGRADED_STATUS_ID,
    name: "Degraded",
    priority: 2,
    isOperationalState: false,
    isOfflineState: false,
  },
  {
    id: OFFLINE_STATUS_ID,
    name: "Offline",
    priority: 3,
    isOperationalState: false,
    isOfflineState: true,
  },
];

const STATUS_IDS: Array<string> = [
  OPERATIONAL_STATUS_ID,
  DEGRADED_STATUS_ID,
  OFFLINE_STATUS_ID,
];

interface WorldSite {
  id: string;
  name: string;
  parentId: string | null;
  currentMonitorStatusId: string | null;
  currentActiveAlertId: string | null;
  shouldAlertWhenUnhealthy: boolean;
  healthRollupPolicy: SiteHealthRollupPolicy;
  offlineThresholdPercent: number;
}

interface WorldDevice {
  id: string;
  siteId: string;
  monitorId: string;
  currentMonitorStatusId: string | null;
  isReachable: boolean | null;
}

interface WorldMonitor {
  id: string;
  currentMonitorStatusId: string | null;
}

interface WorldAlert {
  id: string;
  siteId: string;
  title: string;
  currentAlertStateId: string;
}

interface WorldTimelineRow {
  siteId: string;
  monitorStatusId: string;
  endsAt: Date | null;
}

interface World {
  sites: Array<WorldSite>;
  devices: Array<WorldDevice>;
  monitors: Array<WorldMonitor>;
  alerts: Array<WorldAlert>;
  timeline: Array<WorldTimelineRow>;
  // Sites inside an ongoing maintenance window.
  maintainedSiteIds: Set<string>;
}

// The estate's sites, by tier, and its devices, two a store.
const ROOT_ID: string = uuid(1, 1);
const REGION_IDS: Array<string> = [uuid(1, 11), uuid(1, 12)];
const MARKET_IDS: Array<string> = [
  uuid(1, 111),
  uuid(1, 112),
  uuid(1, 121),
  uuid(1, 122),
];
const STORE_IDS: Array<string> = MARKET_IDS.flatMap(
  (_marketId: string, market: number): Array<string> => {
    return [0, 1, 2].map((store: number): string => {
      return uuid(1, 1000 + market * 10 + store);
    });
  },
);
const DEVICE_COUNT: number = STORE_IDS.length * 2;

// The market a store is in, and the region a market is in.
function marketOfStore(store: number): number {
  return Math.floor(store / 3);
}

function regionOfMarket(market: number): number {
  return Math.floor(market / 2);
}

function deviceId(device: number): string {
  return uuid(2, device + 1);
}

function monitorId(device: number): string {
  return uuid(3, device + 1);
}

function storeOfDevice(device: number): number {
  return Math.floor(device / 2);
}

function buildWorld(): World {
  const site: (
    id: string,
    name: string,
    parentId: string | null,
  ) => WorldSite = (
    id: string,
    name: string,
    parentId: string | null,
  ): WorldSite => {
    return {
      id: id,
      name: name,
      parentId: parentId,
      currentMonitorStatusId: null,
      currentActiveAlertId: null,
      shouldAlertWhenUnhealthy: true,
      healthRollupPolicy: SiteHealthRollupPolicy.WorstStatus,
      offlineThresholdPercent: 50,
    };
  };

  const sites: Array<WorldSite> = [site(ROOT_ID, "Root", null)];

  REGION_IDS.forEach((id: string, region: number): void => {
    sites.push(site(id, `Region ${region + 1}`, ROOT_ID));
  });

  MARKET_IDS.forEach((id: string, market: number): void => {
    sites.push(
      site(id, `Market ${market + 1}`, REGION_IDS[regionOfMarket(market)]!),
    );
  });

  STORE_IDS.forEach((id: string, store: number): void => {
    sites.push(
      site(id, `Store ${store + 1}`, MARKET_IDS[marketOfStore(store)]!),
    );
  });

  const devices: Array<WorldDevice> = [];
  const monitors: Array<WorldMonitor> = [];

  for (let device: number = 0; device < DEVICE_COUNT; device++) {
    devices.push({
      id: deviceId(device),
      siteId: STORE_IDS[storeOfDevice(device)]!,
      monitorId: monitorId(device),
      currentMonitorStatusId: null,
      isReachable: null,
    });
    monitors.push({ id: monitorId(device), currentMonitorStatusId: null });
  }

  return {
    sites: sites,
    devices: devices,
    monitors: monitors,
    alerts: [],
    timeline: [],
    maintainedSiteIds: new Set<string>(),
  };
}

let world: World;
let alertCounter: number = 0;

// The ids a query names: one id, or the list inside QueryHelper.any().
function idsIn(value: unknown): Array<string> {
  if (value === undefined || value === null) {
    return [];
  }

  if (typeof value === "string" || value instanceof ObjectID) {
    return [value.toString().toLowerCase()];
  }

  const parameters: Dictionary<unknown> | undefined = (
    value as { objectLiteralParameters?: Dictionary<unknown> }
  ).objectLiteralParameters;

  if (!parameters) {
    throw new Error("A query this world does not know how to read.");
  }

  return (Object.values(parameters) as Array<Array<unknown>>)
    .flat()
    .map((id: unknown): string => {
      return String(id).toLowerCase();
    });
}

function objectIdOrUndefined(id: string | null): ObjectID | undefined {
  return id ? new ObjectID(id) : undefined;
}

function idOrNull(value: unknown): string | null {
  return value ? (value as ObjectID).toString() : null;
}

function findSite(id: string): WorldSite {
  const site: WorldSite | undefined = world.sites.find(
    (candidate: WorldSite): boolean => {
      return candidate.id === id;
    },
  );

  if (!site) {
    throw new Error(`No site ${id} in this world.`);
  }

  return site;
}

function findDevice(id: string): WorldDevice {
  const device: WorldDevice | undefined = world.devices.find(
    (candidate: WorldDevice): boolean => {
      return candidate.id === id;
    },
  );

  if (!device) {
    throw new Error(`No device ${id} in this world.`);
  }

  return device;
}

// Root first, as getAncestorIds answers.
function ancestorsOf(siteId: string): Array<string> {
  const ancestors: Array<string> = [];
  let parentId: string | null = findSite(siteId).parentId;

  while (parentId) {
    ancestors.unshift(parentId);
    parentId = findSite(parentId).parentId;
  }

  return ancestors;
}

function descendantsOf(siteId: string): Array<string> {
  return world.sites
    .filter((site: WorldSite): boolean => {
      return ancestorsOf(site.id).includes(siteId);
    })
    .map((site: WorldSite): string => {
      return site.id;
    });
}

function siteRow(site: WorldSite): NetworkSite {
  return {
    id: new ObjectID(site.id),
    _id: site.id,
    projectId: PROJECT_ID,
    name: site.name,
    currentMonitorStatusId: objectIdOrUndefined(site.currentMonitorStatusId),
    currentActiveAlertId: objectIdOrUndefined(site.currentActiveAlertId),
    shouldAlertWhenUnhealthy: site.shouldAlertWhenUnhealthy,
    alertSeverityId: new ObjectID(SEVERITY_ID),
    healthRollupPolicy: site.healthRollupPolicy,
    offlineThresholdPercent: site.offlineThresholdPercent,
  } as unknown as NetworkSite;
}

// A device row as the model reads it back: a NULL column is undefined.
function deviceRow(device: WorldDevice): NetworkDevice {
  return {
    id: new ObjectID(device.id),
    _id: device.id,
    projectId: PROJECT_ID,
    siteId: new ObjectID(device.siteId),
    monitoringMethod: NetworkDeviceMonitoringMethod.Monitor,
    monitorId: new ObjectID(device.monitorId),
    currentMonitorStatusId: objectIdOrUndefined(device.currentMonitorStatusId),
    isReachable: device.isReachable === null ? undefined : device.isReachable,
  } as unknown as NetworkDevice;
}

// One health bucket per device, as the grouped aggregate hands them back.
function healthGroupOf(device: WorldDevice): DeviceHealthGroup {
  return {
    siteId: device.siteId,
    monitorStatusId: device.currentMonitorStatusId,
    monitoringMethod: NetworkDeviceMonitoringMethod.Monitor,
    isReachable: device.isReachable,
    hasBeenPolled: false,
    hasBeenSeen: false,
    isStale: false,
    hasDownInterfaces: false,
    deviceCount: 1,
    interfacesDownTotal: 0,
  };
}

/*
 * Called by the health read once it has read the devices, before the rollup
 * writes what it read: where a test lands a status change in the middle of
 * a rollup.
 */
let afterHealthRead: (() => Promise<void>) | null = null;

interface Spies {
  rollups: SpyInstance<typeof NetworkSiteService.recomputeRollupForSite>;
  healthReads: SpyInstance<typeof NetworkDeviceService.getHealthGroupsForSites>;
}

function stubTheWorld(): Spies {
  jest.spyOn(NetworkDeviceService, "findBy").mockImplementation((async (data: {
    query: Dictionary<unknown>;
  }): Promise<Array<NetworkDevice>> => {
    const byId: Array<string> = idsIn(data.query["_id"]);
    const byMonitor: Array<string> = idsIn(data.query["monitorId"]);

    return world.devices
      .filter((device: WorldDevice): boolean => {
        if (data.query["_id"] !== undefined && !byId.includes(device.id)) {
          return false;
        }

        return (
          data.query["monitorId"] === undefined ||
          byMonitor.includes(device.monitorId)
        );
      })
      .slice(0, LIMIT_MAX)
      .map((device: WorldDevice): NetworkDevice => {
        return deviceRow(device);
      });
  }) as never);

  jest
    .spyOn(NetworkDeviceService, "updateColumnsByIdWithoutHooks")
    .mockImplementation((async (data: {
      id: ObjectID;
      data: Dictionary<unknown>;
    }): Promise<void> => {
      const device: WorldDevice = findDevice(data.id.toString());

      if ("currentMonitorStatusId" in data.data) {
        device.currentMonitorStatusId = idOrNull(
          data.data["currentMonitorStatusId"],
        );
      }

      if ("isReachable" in data.data) {
        const value: unknown = data.data["isReachable"];
        device.isReachable = typeof value === "boolean" ? value : null;
      }
    }) as never);

  // The bridge reads Network Device monitors (none here), then the bound ones.
  jest.spyOn(MonitorService, "findBy").mockImplementation((async (data: {
    query: Dictionary<unknown>;
  }): Promise<Array<Monitor>> => {
    if (data.query["monitorType"] === MonitorType.NetworkDevice) {
      return [];
    }

    const ids: Array<string> = idsIn(data.query["_id"]);

    return world.monitors
      .filter((monitor: WorldMonitor): boolean => {
        return ids.includes(monitor.id);
      })
      .map((monitor: WorldMonitor): Monitor => {
        return {
          id: new ObjectID(monitor.id),
          _id: monitor.id,
          monitorType: MonitorType.Ping,
          disableActiveMonitoring: false,
          isArchived: false,
        } as unknown as Monitor;
      });
  }) as never);

  jest
    .spyOn(MonitorStatusService, "findOneBy")
    .mockImplementation((async (data: {
      query: Dictionary<unknown>;
    }): Promise<MonitorStatus | null> => {
      const id: string | undefined = idsIn(data.query["_id"])[0];
      const status: (typeof STATUSES)[number] | undefined = STATUSES.find(
        (candidate: (typeof STATUSES)[number]): boolean => {
          return candidate.id === id;
        },
      );

      return status
        ? ({
            id: new ObjectID(status.id),
            _id: status.id,
            isOfflineState: status.isOfflineState,
          } as unknown as MonitorStatus)
        : null;
    }) as never);

  jest
    .spyOn(MonitorStatusService, "findBy")
    .mockImplementation((async (): Promise<Array<MonitorStatus>> => {
      return STATUSES.map(
        (status: (typeof STATUSES)[number]): MonitorStatus => {
          return {
            id: new ObjectID(status.id),
            _id: status.id,
            name: status.name,
            priority: status.priority,
            isOperationalState: status.isOperationalState,
            isOfflineState: status.isOfflineState,
          } as unknown as MonitorStatus;
        },
      );
    }) as never);

  jest
    .spyOn(NetworkSiteService, "findOneById")
    .mockImplementation((async (data: {
      id: ObjectID;
    }): Promise<NetworkSite | null> => {
      const site: WorldSite | undefined = world.sites.find(
        (candidate: WorldSite): boolean => {
          return candidate.id === data.id.toString();
        },
      );

      return site ? siteRow(site) : null;
    }) as never);

  jest.spyOn(NetworkSiteService, "getAncestorIds").mockImplementation((async (
    siteId: ObjectID,
  ): Promise<Array<ObjectID>> => {
    return ancestorsOf(siteId.toString()).map((id: string): ObjectID => {
      return new ObjectID(id);
    });
  }) as never);

  jest
    .spyOn(NetworkSiteService, "getDescendantSiteIds")
    .mockImplementation((async (siteId: ObjectID): Promise<Array<ObjectID>> => {
      return descendantsOf(siteId.toString()).map((id: string): ObjectID => {
        return new ObjectID(id);
      });
    }) as never);

  jest
    .spyOn(NetworkSiteService, "updateColumnsByIdWithoutHooks")
    .mockImplementation((async (data: {
      id: ObjectID;
      data: Dictionary<unknown>;
    }): Promise<void> => {
      const site: WorldSite = findSite(data.id.toString());

      if ("currentMonitorStatusId" in data.data) {
        site.currentMonitorStatusId = idOrNull(
          data.data["currentMonitorStatusId"],
        );
      }

      if ("currentActiveAlertId" in data.data) {
        site.currentActiveAlertId = idOrNull(data.data["currentActiveAlertId"]);
      }
    }) as never);

  jest
    .spyOn(
      NetworkSiteMaintenanceSuppression,
      "getSiteIdsUnderOngoingMaintenance",
    )
    .mockImplementation((async (): Promise<Set<string>> => {
      return new Set<string>(world.maintainedSiteIds);
    }) as never);

  const healthReads: SpyInstance<
    typeof NetworkDeviceService.getHealthGroupsForSites
  > = jest
    .spyOn(NetworkDeviceService, "getHealthGroupsForSites")
    .mockImplementation((async (data: {
      siteIds: Array<ObjectID>;
    }): Promise<Array<DeviceHealthGroup>> => {
      const siteIds: Array<string> = data.siteIds.map(
        (siteId: ObjectID): string => {
          return siteId.toString();
        },
      );

      const groups: Array<DeviceHealthGroup> = world.devices
        .filter((device: WorldDevice): boolean => {
          return siteIds.includes(device.siteId);
        })
        .map((device: WorldDevice): DeviceHealthGroup => {
          return healthGroupOf(device);
        });

      if (afterHealthRead) {
        await afterHealthRead();
      }

      return groups;
    }) as never);

  jest
    .spyOn(NetworkSiteStatusTimelineService, "updateBy")
    .mockImplementation((async (data: {
      query: Dictionary<unknown>;
      data: Dictionary<unknown>;
    }): Promise<number> => {
      const siteId: string = String(data.query["siteId"]);
      let closed: number = 0;

      for (const row of world.timeline) {
        if (row.siteId === siteId && row.endsAt === null) {
          row.endsAt = data.data["endsAt"] as Date;
          closed++;
        }
      }

      return closed;
    }) as never);

  jest
    .spyOn(NetworkSiteStatusTimelineService, "create")
    .mockImplementation((async (data: {
      data: NetworkSiteStatusTimeline;
    }): Promise<NetworkSiteStatusTimeline> => {
      world.timeline.push({
        siteId: data.data.siteId!.toString(),
        monitorStatusId: data.data.monitorStatusId!.toString(),
        endsAt: null,
      });

      return data.data;
    }) as never);

  jest.spyOn(AlertSeverityService, "findOneBy").mockResolvedValue({
    id: new ObjectID(SEVERITY_ID),
  } as never);

  jest.spyOn(NetworkSiteOwnerUserService, "getSiteOwners").mockResolvedValue({
    ownerUserIds: [],
    ownerTeamIds: [],
  } as never);

  jest.spyOn(AlertService, "create").mockImplementation((async (data: {
    data: Alert;
  }): Promise<Alert> => {
    alertCounter++;
    const id: string = uuid(5, alertCounter);
    const siteName: string = String(data.data.title).replace(
      /^Network site (.*) is .*$/,
      "$1",
    );
    const site: WorldSite | undefined = world.sites.find(
      (candidate: WorldSite): boolean => {
        return candidate.name === siteName;
      },
    );

    world.alerts.push({
      id: id,
      siteId: site ? site.id : "",
      title: String(data.data.title),
      currentAlertStateId: OPEN_STATE_ID,
    });

    const created: Alert = new Alert(new ObjectID(id));
    created.title = String(data.data.title);
    return created;
  }) as never);

  jest.spyOn(AlertService, "findOneById").mockImplementation((async (data: {
    id: ObjectID;
  }): Promise<Alert | null> => {
    const alert: WorldAlert | undefined = world.alerts.find(
      (candidate: WorldAlert): boolean => {
        return candidate.id === data.id.toString();
      },
    );

    return alert
      ? ({
          id: new ObjectID(alert.id),
          _id: alert.id,
          currentAlertStateId: new ObjectID(alert.currentAlertStateId),
        } as unknown as Alert)
      : null;
  }) as never);

  jest
    .spyOn(AlertStateTimelineService, "getResolvedStateIdForProject")
    .mockResolvedValue(new ObjectID(RESOLVED_STATE_ID) as never);

  jest
    .spyOn(AlertStateTimelineService, "create")
    .mockImplementation((async (data: {
      data: AlertStateTimeline;
    }): Promise<AlertStateTimeline> => {
      const alert: WorldAlert | undefined = world.alerts.find(
        (candidate: WorldAlert): boolean => {
          return candidate.id === data.data.alertId!.toString();
        },
      );

      if (alert) {
        alert.currentAlertStateId = data.data.alertStateId!.toString();
      }

      return data.data;
    }) as never);

  for (const level of ["debug", "info", "warn", "error"] as const) {
    jest.spyOn(logger, level).mockImplementation((): void => {
      return undefined;
    });
  }

  return {
    rollups: jest.spyOn(NetworkSiteService, "recomputeRollupForSite"),
    healthReads: healthReads,
  };
}

/*
 * How the status changes are rolled up:
 *
 *   - "today": where each changed, its sites' chains one after another, as
 *     the bridge did before #12355 (each site, then each site above it,
 *     nearest first);
 *   - "queued": marked due, and rolled up by the project's job;
 *   - "inline": where each changed, with no Valkey, each site once.
 */
type Mode = "today" | "queued" | "inline";

let valkey: FakeSiteRollupRedis;
let valkeyIsUp: boolean;
let queue: DeduplicatedQueueInMemory;
let spies: Spies;

// The job's deadline; a test ends it to stop a run part way.
let jobDeadline: JobDeadline;

// The sites each run of the project's job rolled up, in order.
let rolledUpByRun: Array<Array<string>>;

function startWorld(mode: Mode): void {
  jest.restoreAllMocks();

  world = buildWorld();
  alertCounter = 0;
  afterHealthRead = null;
  rolledUpByRun = [];
  jobDeadline = JobDeadline.none();

  spies = stubTheWorld();

  valkey = new FakeSiteRollupRedis();
  valkeyIsUp = mode === "queued";
  queue = new DeduplicatedQueueInMemory();

  jest.spyOn(Redis, "getClient").mockImplementation((): ClientType | null => {
    return valkey as unknown as ClientType;
  });
  jest.spyOn(Redis, "isConnected").mockImplementation((): boolean => {
    return valkeyIsUp;
  });
  jest.spyOn(Queue, "addJob").mockImplementation((async (
    _queueName: string,
    jobId: string,
    name: string,
    data: JSONObject,
    options: AddJobOptionsInMemory,
  ): Promise<unknown> => {
    queue.add(jobId, name, data, options);
    return {};
  }) as never);

  if (mode === "today") {
    jest
      .spyOn(NetworkSiteService, "recomputeRollupsForSitesAndAncestors")
      .mockImplementation((async (data: {
        siteIds: Array<ObjectID>;
      }): Promise<SiteRollupRun> => {
        for (const siteId of data.siteIds) {
          await NetworkSiteService.recomputeRollupForSite(siteId);

          // Root first, so the nearest site above is the last.
          const ancestorIds: Array<ObjectID> =
            await NetworkSiteService.getAncestorIds(siteId);

          for (const ancestorId of ancestorIds.reverse()) {
            await NetworkSiteService.recomputeRollupForSite(ancestorId);
          }
        }

        return { rolledUp: 0, notReached: [] };
      }) as never);
  }
}

// What MonitorStatusTimelineService runs once a monitor's status moves.
async function statusChanges(device: number, statusId: string): Promise<void> {
  world.monitors[device]!.currentMonitorStatusId = statusId;

  await NetworkSiteService.onMonitorStatusChanged({
    projectId: PROJECT_ID,
    monitorIds: [new ObjectID(monitorId(device))],
    monitorStatusId: new ObjectID(statusId),
  });
}

// The project's job, as the Worker runs it (RecomputeDueRollups).
async function runJob(job: QueuedJobInMemory): Promise<void> {
  expect(job.name).toBe(NETWORK_SITE_ROLLUP_JOB);

  const before: number = spies.rollups.mock.calls.length;

  try {
    await NetworkSiteService.recomputeDueRollups({
      projectId: new ObjectID(String(job.data["projectId"])),
      deadline: jobDeadline,
    });
  } finally {
    rolledUpByRun.push(
      spies.rollups.mock.calls
        .slice(before)
        .map((call: Array<unknown>): string => {
          return String(call[0]);
        }),
    );
  }
}

async function runJobs(): Promise<number> {
  return await queue.drain(runJob);
}

interface Change {
  device: number;
  statusId: string;
}

function change(device: number, statusId: string): Change {
  return { device: device, statusId: statusId };
}

// Both devices of each store.
function storeDevices(stores: Array<number>, statusId: string): Array<Change> {
  return stores.flatMap((store: number): Array<Change> => {
    return [change(store * 2, statusId), change(store * 2 + 1, statusId)];
  });
}

function everyDevice(statusId: string): Array<Change> {
  return storeDevices(
    STORE_IDS.map((_id: string, store: number): number => {
      return store;
    }),
    statusId,
  );
}

function statusName(statusId: string | null): string {
  return (
    STATUSES.find((status: (typeof STATUSES)[number]): boolean => {
      return status.id === statusId;
    })?.name || "none"
  );
}

interface SiteState {
  site: string;
  status: string;
  // Every status the site's timeline recorded, in order; the open one last.
  timeline: Array<string>;
  // Every alert the site opened, in order, and whether it is open.
  alerts: Array<string>;
}

function stateOfEverySite(): Array<SiteState> {
  return world.sites.map((site: WorldSite): SiteState => {
    return {
      site: site.name,
      status: statusName(site.currentMonitorStatusId),
      timeline: world.timeline
        .filter((row: WorldTimelineRow): boolean => {
          return row.siteId === site.id;
        })
        .map((row: WorldTimelineRow): string => {
          return `${statusName(row.monitorStatusId)}${row.endsAt ? "" : " (open)"}`;
        }),
      alerts: world.alerts
        .filter((alert: WorldAlert): boolean => {
          return alert.siteId === site.id;
        })
        .map((alert: WorldAlert): string => {
          return `${alert.title} (${
            alert.currentAlertStateId === OPEN_STATE_ID ? "open" : "resolved"
          })`;
        }),
    };
  });
}

/*
 * The status each site's devices give it: every site rolled up once more,
 * on a copy of the world.
 */
async function statusesFromScratch(): Promise<Dictionary<string>> {
  const live: World = world;

  world = {
    sites: live.sites.map((site: WorldSite): WorldSite => {
      return { ...site };
    }),
    devices: live.devices.map((device: WorldDevice): WorldDevice => {
      return { ...device };
    }),
    monitors: live.monitors.map((monitor: WorldMonitor): WorldMonitor => {
      return { ...monitor };
    }),
    alerts: live.alerts.map((alert: WorldAlert): WorldAlert => {
      return { ...alert };
    }),
    timeline: live.timeline.map((row: WorldTimelineRow): WorldTimelineRow => {
      return { ...row };
    }),
    maintainedSiteIds: new Set<string>(live.maintainedSiteIds),
  };

  const statuses: Dictionary<string> = {};

  try {
    for (const site of world.sites) {
      await NetworkSiteService.recomputeRollupForSite(new ObjectID(site.id));
    }

    for (const site of world.sites) {
      statuses[site.name] = statusName(site.currentMonitorStatusId);
    }
  } finally {
    world = live;
  }

  return statuses;
}

/*
 * Plays the phases of status changes. "today" and "inline" roll each up
 * as it comes; "queued" runs the project's jobs after each phase, as the
 * Worker would once the burst's delay is out. The timeline rows each
 * phase added, per site.
 */
async function play(
  mode: Mode,
  phases: Array<Array<Change>>,
): Promise<Array<Dictionary<number>>> {
  startWorld(mode);

  const transitions: Array<Dictionary<number>> = [];

  for (const phase of phases) {
    const rowsBefore: number = world.timeline.length;

    for (const step of phase) {
      await statusChanges(step.device, step.statusId);
    }

    if (mode === "queued") {
      await runJobs();
    }

    const added: Dictionary<number> = {};

    for (const row of world.timeline.slice(rowsBefore)) {
      const name: string = findSite(row.siteId).name;
      added[name] = (added[name] || 0) + 1;
    }

    transitions.push(added);
  }

  return transitions;
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("a status change marks its sites due, and rolls none up itself", () => {
  beforeEach(() => {
    startWorld("queued");
  });

  it("stamps the device, marks its store due and queues the project's one job", async () => {
    await statusChanges(0, OFFLINE_STATUS_ID);

    expect(world.devices[0]!.currentMonitorStatusId).toBe(OFFLINE_STATUS_ID);
    expect(world.devices[0]!.isReachable).toBe(false);

    // No site was rolled up: no device read, no rollup, no timeline row.
    expect(spies.rollups).not.toHaveBeenCalled();
    expect(spies.healthReads).not.toHaveBeenCalled();
    expect(world.timeline).toEqual([]);

    expect(
      valkey.members(NetworkSiteRollupQueue.getDueKey(PROJECT_ID)),
    ).toEqual([STORE_IDS[0]]);
    expect(queue.added.length).toBe(1);
    expect(
      queue.isWaiting(NetworkSiteRollupQueue.getDeduplicationId(PROJECT_ID)),
    ).toBe(true);
  });

  it("rolls the store, its market, its region and the root up once the job runs", async () => {
    await statusChanges(0, OFFLINE_STATUS_ID);
    await runJobs();

    expect(rolledUpByRun).toEqual([
      [STORE_IDS[0], MARKET_IDS[0], REGION_IDS[0], ROOT_ID],
    ]);
    expect(findSite(STORE_IDS[0]!).currentMonitorStatusId).toBe(
      OFFLINE_STATUS_ID,
    );
    expect(findSite(ROOT_ID).currentMonitorStatusId).toBe(OFFLINE_STATUS_ID);
  });
});

describe("a burst rolls each affected site up once", () => {
  it("rolls 19 sites up once each for 24 status changes, where each change used to roll its chain of 4", async () => {
    await play("today", [everyDevice(OFFLINE_STATUS_ID)]);

    const today: number = spies.rollups.mock.calls.length;

    await play("queued", [everyDevice(OFFLINE_STATUS_ID)]);

    // 24 status changes, a chain of 4 each.
    expect(today).toBe(24 * 4);

    // One job: 12 stores, 4 markets, 2 regions and the root, once each.
    expect(queue.runs.length).toBe(1);
    expect(queue.dropped.length).toBe(23);
    expect(rolledUpByRun.length).toBe(1);
    expect(rolledUpByRun[0]!.length).toBe(19);
    expect(new Set(rolledUpByRun[0]).size).toBe(19);
  });

  it("rolls the lowest sites up first, each before the sites above it", async () => {
    await play("queued", [storeDevices([0, 4, 9], OFFLINE_STATUS_ID)]);

    const order: Array<string> = rolledUpByRun[0]!;
    const depthOf: (siteId: string) => number = (siteId: string): number => {
      return ancestorsOf(siteId).length;
    };

    expect(order.length).toBe(3 + 3 + 2 + 1);

    for (let index: number = 1; index < order.length; index++) {
      expect(depthOf(order[index - 1]!)).toBeGreaterThanOrEqual(
        depthOf(order[index]!),
      );
    }
  });

  it("reads each affected site's devices once, however many of them changed", async () => {
    await play("queued", [storeDevices([0, 1, 2], OFFLINE_STATUS_ID)]);

    // 3 stores, their market, its region, the root.
    expect(spies.healthReads).toHaveBeenCalledTimes(6);
  });
});

describe("the same statuses, timeline rows and alerts as rolling each change up as it came", () => {
  /*
   * Phases in which no site changes status twice when each status change is
   * rolled up as it comes, so a rollup per site per phase can only say the
   * same (the test checks that of "today" first). A status that lasts less
   * than a burst is not on a site's timeline any more; the next suite pins
   * what holds then.
   */
  const OUTAGE_IN_REGION_ONE: Array<Change> = [
    change(4, OFFLINE_STATUS_ID),
    change(0, OFFLINE_STATUS_ID),
    change(8, OFFLINE_STATUS_ID),
    change(2, OFFLINE_STATUS_ID),
    change(6, OFFLINE_STATUS_ID),
    change(10, OFFLINE_STATUS_ID),
    change(5, OFFLINE_STATUS_ID),
    change(1, OFFLINE_STATUS_ID),
    change(9, OFFLINE_STATUS_ID),
    change(3, OFFLINE_STATUS_ID),
    change(7, OFFLINE_STATUS_ID),
    change(11, OFFLINE_STATUS_ID),
    // Store 7, under maintenance: its market and region do not count it.
    change(12, OFFLINE_STATUS_ID),
    change(13, OFFLINE_STATUS_ID),
  ];

  const PARTIAL_RECOVERY: Array<Change> = [
    ...storeDevices([0, 1, 2], OPERATIONAL_STATUS_ID),
    change(6, DEGRADED_STATUS_ID),
    change(7, OPERATIONAL_STATUS_ID),
    ...storeDevices([6], OPERATIONAL_STATUS_ID),
  ];

  const FULL_RECOVERY: Array<Change> = [
    change(6, OPERATIONAL_STATUS_ID),
    ...storeDevices([4, 5], OPERATIONAL_STATUS_ID),
  ];

  const PHASES: Array<Array<Change>> = [
    everyDevice(OPERATIONAL_STATUS_ID),
    OUTAGE_IN_REGION_ONE,
    PARTIAL_RECOVERY,
    FULL_RECOVERY,
  ];

  async function playWithMaintenance(mode: Mode): Promise<{
    transitions: Array<Dictionary<number>>;
    sites: Array<SiteState>;
  }> {
    startWorld(mode);
    const transitions: Array<Dictionary<number>> = await playIn(mode);

    return { transitions: transitions, sites: stateOfEverySite() };
  }

  // play(), on the world startWorld made, with store 7 under maintenance.
  async function playIn(mode: Mode): Promise<Array<Dictionary<number>>> {
    world.maintainedSiteIds = new Set<string>([STORE_IDS[6]!]);

    const transitions: Array<Dictionary<number>> = [];

    for (const phase of PHASES) {
      const rowsBefore: number = world.timeline.length;

      for (const step of phase) {
        await statusChanges(step.device, step.statusId);
      }

      if (mode === "queued") {
        await runJobs();
      }

      const added: Dictionary<number> = {};

      for (const row of world.timeline.slice(rowsBefore)) {
        const name: string = findSite(row.siteId).name;
        added[name] = (added[name] || 0) + 1;
      }

      transitions.push(added);
    }

    return transitions;
  }

  it("is a scenario in which no site changes status twice in a phase today", async () => {
    const today: {
      transitions: Array<Dictionary<number>>;
      sites: Array<SiteState>;
    } = await playWithMaintenance("today");

    for (const phase of today.transitions) {
      for (const count of Object.values(phase)) {
        expect(count).toBe(1);
      }
    }

    // And it is the scenario it says it is.
    const byName: Dictionary<SiteState> = {};
    for (const site of today.sites) {
      byName[site.site] = site;
    }

    expect(byName["Store 7"]!.timeline).toEqual([
      "Operational",
      "Offline",
      "Operational (open)",
    ]);
    // Store 7's outage was planned: its market and region stayed up.
    expect(byName["Market 3"]!.timeline).toEqual(["Operational (open)"]);
    expect(byName["Region 2"]!.timeline).toEqual(["Operational (open)"]);
    expect(byName["Store 4"]!.timeline).toEqual([
      "Operational",
      "Offline",
      "Degraded",
      "Operational (open)",
    ]);
    expect(byName["Root"]!.timeline).toEqual([
      "Operational",
      "Offline",
      "Operational (open)",
    ]);
    expect(byName["Root"]!.alerts).toEqual([
      "Network site Root is Offline (resolved)",
    ]);
  });

  it("leaves every site's status, timeline and alerts as today, when the project's job rolls them up", async () => {
    const today: Array<SiteState> = (await playWithMaintenance("today")).sites;
    const queued: Array<SiteState> = (await playWithMaintenance("queued"))
      .sites;

    expect(queued).toEqual(today);
    // One job a phase.
    expect(queue.runs.length).toBe(PHASES.length);
  });

  it("leaves them as today when the status changes roll their sites up themselves, without Valkey", async () => {
    const today: Array<SiteState> = (await playWithMaintenance("today")).sites;
    const inline: Array<SiteState> = (await playWithMaintenance("inline"))
      .sites;

    expect(inline).toEqual(today);
    expect(queue.added.length).toBe(0);
  });
});

interface Scenario {
  maintained: Array<number>;
  thresholdSites: Array<number>;
  phases: Array<Array<Change>>;
  // In each phase, how many of its changes land while the job runs.
  landingInRun: Array<number>;
}

/*
 * The status changes of a seed: the same order on every run, so a failing
 * order can be run again and read (Tests/Helpers/SeededRandom).
 */
function scenario(seed: number): Scenario {
  // A whole number below the count.
  const pick: SeededRandom = seededRandom(seed);

  const phases: Array<Array<Change>> = [everyDevice(OPERATIONAL_STATUS_ID)];
  const landingInRun: Array<number> = [0];

  const phaseCount: number = 3 + pick(4);

  for (let phase: number = 0; phase < phaseCount; phase++) {
    const changes: Array<Change> = [];
    const size: number = 1 + pick(18);

    for (let step: number = 0; step < size; step++) {
      changes.push(change(pick(DEVICE_COUNT), STATUS_IDS[pick(3)]!));
    }

    phases.push(changes);
    // At least one change comes before the job, so the job has a site to roll up.
    landingInRun.push(pick(Math.min(4, size - 1) + 1));
  }

  return {
    maintained: [pick(STORE_IDS.length), pick(STORE_IDS.length)].slice(
      0,
      pick(3),
    ),
    // Some sites count a share of devices down, not the worst of them.
    thresholdSites: [pick(7), pick(7), pick(19)],
    phases: phases,
    landingInRun: landingInRun,
  };
}

function applyScenarioSites(data: Scenario): void {
  world.maintainedSiteIds = new Set<string>(
    data.maintained.map((store: number): string => {
      return STORE_IDS[store]!;
    }),
  );

  for (const index of data.thresholdSites) {
    world.sites[index]!.healthRollupPolicy =
      SiteHealthRollupPolicy.PercentThreshold;
  }
}

interface Outcome {
  statuses: Dictionary<string>;
  openTimelineRows: Dictionary<Array<string>>;
  sitesWithOpenAlert: Array<string>;
}

function outcome(): Outcome {
  const statuses: Dictionary<string> = {};
  const openTimelineRows: Dictionary<Array<string>> = {};

  for (const site of world.sites) {
    statuses[site.name] = statusName(site.currentMonitorStatusId);
    openTimelineRows[site.name] = world.timeline
      .filter((row: WorldTimelineRow): boolean => {
        return row.siteId === site.id && row.endsAt === null;
      })
      .map((row: WorldTimelineRow): string => {
        return statusName(row.monitorStatusId);
      });
  }

  return {
    statuses: statuses,
    openTimelineRows: openTimelineRows,
    sitesWithOpenAlert: world.alerts
      .filter((alert: WorldAlert): boolean => {
        return alert.currentAlertStateId === OPEN_STATE_ID;
      })
      .map((alert: WorldAlert): string => {
        return findSite(alert.siteId).name;
      })
      .sort(),
  };
}

// Every site holds its status, one open row for it, and the alert it says it holds.
function expectEverySiteConsistent(): void {
  for (const site of world.sites) {
    const openRows: Array<WorldTimelineRow> = world.timeline.filter(
      (row: WorldTimelineRow): boolean => {
        return row.siteId === site.id && row.endsAt === null;
      },
    );
    const openAlerts: Array<WorldAlert> = world.alerts.filter(
      (alert: WorldAlert): boolean => {
        return (
          alert.siteId === site.id &&
          alert.currentAlertStateId === OPEN_STATE_ID
        );
      },
    );

    expect(openRows.length).toBe(site.currentMonitorStatusId ? 1 : 0);
    expect(openRows[0]?.monitorStatusId || null).toBe(
      site.currentMonitorStatusId,
    );
    expect(openAlerts.length).toBeLessThanOrEqual(1);
    expect(site.currentActiveAlertId).toBe(openAlerts[0]?.id || null);
  }
}

describe("every site ends at the status its devices give it, whatever the order", () => {
  const SEEDS: Array<number> = Array.from(
    { length: 25 },
    (_value: unknown, index: number): number => {
      return 12355 + index * 7919;
    },
  );

  it.each(SEEDS)(
    "after the status changes of seed %i, some landing while the job rolls a site up",
    async (seed: number) => {
      const data: Scenario = scenario(seed);

      // As each change came, in order.
      startWorld("today");
      applyScenarioSites(data);

      for (const phase of data.phases) {
        for (const step of phase) {
          await statusChanges(step.device, step.statusId);
        }
      }

      const today: Outcome = outcome();
      expectEverySiteConsistent();

      // Marked due, rolled up by the project's jobs, some landing mid-rollup.
      startWorld("queued");
      applyScenarioSites(data);

      const landedInRun: { count: number } = { count: 0 };

      for (let phase: number = 0; phase < data.phases.length; phase++) {
        const changes: Array<Change> = data.phases[phase]!;
        const inRun: number = data.landingInRun[phase]!;
        const before: Array<Change> = changes.slice(0, changes.length - inRun);
        const landing: Array<Change> = changes.slice(changes.length - inRun);

        for (const step of before) {
          await statusChanges(step.device, step.statusId);
        }

        /*
         * The rest land in the job's run, each after a rollup has read its
         * devices and before it writes what it read.
         */
        afterHealthRead = async (): Promise<void> => {
          const step: Change | undefined = landing.shift();

          if (step) {
            landedInRun.count++;
            await statusChanges(step.device, step.statusId);
          }
        };

        await runJobs();
        afterHealthRead = null;

        // A run with fewer rollups than changes to land: the rest come after.
        for (const step of landing.splice(0)) {
          await statusChanges(step.device, step.statusId);
        }

        await runJobs();
      }

      const queued: Outcome = outcome();
      expectEverySiteConsistent();

      expect(queued).toEqual(today);
      expect(queued.statuses).toEqual(await statusesFromScratch());

      // No run rolled a site up twice.
      for (const run of rolledUpByRun) {
        expect(new Set(run).size).toBe(run.length);
      }

      // The scenarios do land changes mid-rollup.
      if (data.landingInRun.some(Boolean)) {
        expect(landedInRun.count).toBeGreaterThan(0);
      }
    },
  );

  it("rolls a site up again when its device changed after the rollup read it and before it wrote", async () => {
    startWorld("queued");

    await statusChanges(0, OPERATIONAL_STATUS_ID);
    await statusChanges(1, OPERATIONAL_STATUS_ID);
    await runJobs();

    expect(findSite(STORE_IDS[0]!).currentMonitorStatusId).toBe(
      OPERATIONAL_STATUS_ID,
    );

    // The store's rollup reads its devices, then device 0 goes Offline.
    await statusChanges(1, OPERATIONAL_STATUS_ID);
    afterHealthRead = async (): Promise<void> => {
      afterHealthRead = null;
      await statusChanges(0, OFFLINE_STATUS_ID);
    };

    await queue.runWaiting(runJob);

    // The store was written from what it read before the change.
    expect(findSite(STORE_IDS[0]!).currentMonitorStatusId).toBe(
      OPERATIONAL_STATUS_ID,
    );
    // The change, made while the job ran, kept the job after it.
    expect(queue.waitingCount()).toBe(1);

    await runJobs();

    expect(findSite(STORE_IDS[0]!).currentMonitorStatusId).toBe(
      OFFLINE_STATUS_ID,
    );
    expect(findSite(ROOT_ID).currentMonitorStatusId).toBe(OFFLINE_STATUS_ID);
    expectEverySiteConsistent();
  });

  it("opens one alert for a site, however many status changes come at once", async () => {
    startWorld("queued");

    await play("queued", [
      everyDevice(OPERATIONAL_STATUS_ID),
      everyDevice(OFFLINE_STATUS_ID),
    ]);

    for (const site of world.sites) {
      expect(
        world.alerts.filter((alert: WorldAlert): boolean => {
          return alert.siteId === site.id;
        }).length,
      ).toBe(1);
    }

    expectEverySiteConsistent();
  });
});

describe("the project's job, out of time or failing part way", () => {
  it("stops between sites once its deadline passes, and the next job rolls up the rest, each once", async () => {
    startWorld("queued");

    for (const step of everyDevice(OFFLINE_STATUS_ID)) {
      await statusChanges(step.device, step.statusId);
    }

    // The time limit runs out during the fifth site's rollup.
    jobDeadline = new JobDeadline();
    let healthReads: number = 0;

    afterHealthRead = async (): Promise<void> => {
      healthReads++;

      if (healthReads === 5) {
        jobDeadline.end();
      }
    };

    await queue.runWaiting(runJob);
    afterHealthRead = null;

    expect(rolledUpByRun[0]!.length).toBe(5);

    // The rest are due again, and the next job is queued to run at once.
    const due: Array<string> = valkey.members(
      NetworkSiteRollupQueue.getDueKey(PROJECT_ID),
    );
    expect(due.length).toBe(19 - 5);
    expect(
      valkey.sets.has(NetworkSiteRollupQueue.getTakenKey(PROJECT_ID)),
    ).toBe(false);
    expect(queue.waitingCount()).toBe(1);
    expect(queue.added[queue.added.length - 1]!.options.delayInMs).toBe(
      undefined,
    );

    jobDeadline = JobDeadline.none();
    await runJobs();

    const rolledUp: Array<string> = rolledUpByRun.flat();
    expect(rolledUp.length).toBe(19);
    expect(new Set(rolledUp).size).toBe(19);

    for (const site of world.sites) {
      expect(site.currentMonitorStatusId).toBe(OFFLINE_STATUS_ID);
    }
  });

  it("rolls the other sites up when one site's rollup fails, and logs it", async () => {
    startWorld("queued");

    for (const step of storeDevices([0, 3], OFFLINE_STATUS_ID)) {
      await statusChanges(step.device, step.statusId);
    }

    // The market's own row cannot be read.
    const failingSiteId: string = MARKET_IDS[0]!;

    jest
      .spyOn(NetworkSiteService, "findOneById")
      .mockImplementation((async (data: {
        id: ObjectID;
      }): Promise<NetworkSite | null> => {
        if (data.id.toString() === failingSiteId) {
          throw new Error("the database went away");
        }

        return siteRow(findSite(data.id.toString()));
      }) as never);

    await runJobs();

    expect(findSite(failingSiteId).currentMonitorStatusId).toBe(null);
    expect(findSite(STORE_IDS[0]!).currentMonitorStatusId).toBe(
      OFFLINE_STATUS_ID,
    );
    expect(findSite(MARKET_IDS[1]!).currentMonitorStatusId).toBe(
      OFFLINE_STATUS_ID,
    );
    expect(findSite(ROOT_ID).currentMonitorStatusId).toBe(OFFLINE_STATUS_ID);
    expect(logger.error).toHaveBeenCalledWith(
      expect.stringContaining(`rollup failed for site ${failingSiteId}`),
      { siteId: failingSiteId },
    );
    // The job itself succeeded: nothing to run again.
    expect(queue.failed).toEqual([]);
  });

  it("keeps the sites it took when Valkey fails part way, and rolls them up when BullMQ runs it again", async () => {
    startWorld("queued");

    await statusChanges(0, OFFLINE_STATUS_ID);

    // The sites are taken and rolled up; telling Valkey the job is done fails.
    afterHealthRead = async (): Promise<void> => {
      valkey.failing.add("del");
    };
    await queue.runWaiting(runJob);
    afterHealthRead = null;
    valkey.failing.clear();

    expect(
      valkey.members(NetworkSiteRollupQueue.getTakenKey(PROJECT_ID)),
    ).toEqual([STORE_IDS[0]]);
    expect(queue.waitingCount()).toBe(1);

    await runJobs();

    expect(
      valkey.sets.has(NetworkSiteRollupQueue.getTakenKey(PROJECT_ID)),
    ).toBe(false);
    expect(findSite(ROOT_ID).currentMonitorStatusId).toBe(OFFLINE_STATUS_ID);
    expect(queue.failed).toEqual([]);
  });

  it("does nothing when nothing is due", async () => {
    startWorld("queued");

    queue.add("a-job", NETWORK_SITE_ROLLUP_JOB, {
      projectId: PROJECT_ID.toString(),
    });

    await runJobs();

    expect(spies.rollups).not.toHaveBeenCalled();
    // The sites due, then those to roll up by themselves (#12374): one MULTI each, and nothing written.
    expect(valkey.calls).toEqual([
      "exec",
      "sunionstore",
      "del",
      "expire",
      "smembers",
      "exec",
      "sunionstore",
      "del",
      "expire",
      "smembers",
    ]);
  });
});

describe("without Valkey, a status change rolls its sites up itself", () => {
  it("rolls each of its sites and each site above them up once", async () => {
    startWorld("inline");

    // A Network Device monitor's status change reaches two stores of one market.
    await statusChanges(0, OFFLINE_STATUS_ID);
    spies.rollups.mockClear();

    jest
      .spyOn(NetworkDeviceService, "findBy")
      .mockImplementation((async (): Promise<Array<NetworkDevice>> => {
        return [world.devices[0]!, world.devices[2]!].map(
          (device: WorldDevice): NetworkDevice => {
            return deviceRow(device);
          },
        );
      }) as never);

    await statusChanges(0, OFFLINE_STATUS_ID);

    const rolledUp: Array<string> = spies.rollups.mock.calls.map(
      (call: Array<unknown>): string => {
        return String(call[0]);
      },
    );

    // Store 1 and store 2, then market 1, region 1 and the root, once each.
    expect(rolledUp).toEqual([
      STORE_IDS[0],
      STORE_IDS[1],
      MARKET_IDS[0],
      REGION_IDS[0],
      ROOT_ID,
    ]);
    expect(queue.added).toEqual([]);
  });

  it("rolls them up itself too when the job cannot be queued", async () => {
    startWorld("queued");

    jest
      .spyOn(Queue, "addJob")
      .mockRejectedValue(new Error("queue is down") as never);

    await statusChanges(0, OFFLINE_STATUS_ID);

    expect(spies.rollups).toHaveBeenCalledTimes(4);
    expect(findSite(ROOT_ID).currentMonitorStatusId).toBe(OFFLINE_STATUS_ID);
  });
});

/*
 * NOTHING BUT THE PROJECT'S JOB ROLLS A SITE UP WHILE VALKEY IS UP (#12526).
 *
 * A rollup reads its site - its status and its open alert - then its
 * devices, and writes what changed. Another rollup of the site in between
 * wrote the transition first, and the job then wrote it again from what it
 * had read: a second timeline row for one change, and a second alert that
 * took the site from the first, which stayed open for good. A maintenance
 * window starting and a rollup policy edit both did that, rolling their
 * sites up where they changed. Now they mark them due, as a status change
 * does, and the project's job after this one rolls them up.
 */
describe("a change that lands while the job rolls a site up leaves the site to the project's job", () => {
  // Every device operational and rolled up; then store 1's first device goes offline.
  async function storeOneGoesOffline(): Promise<void> {
    startWorld("queued");

    for (const step of everyDevice(OPERATIONAL_STATUS_ID)) {
      await statusChanges(step.device, step.statusId);
    }

    await runJobs();
    await statusChanges(0, OFFLINE_STATUS_ID);
  }

  // The change, once the job's rollup of the site has read it and its devices, and before it writes.
  function whileTheJobRollsUp(
    siteId: string,
    landing: () => Promise<void>,
  ): void {
    afterHealthRead = async (): Promise<void> => {
      const calls: Array<Array<unknown>> = spies.rollups.mock.calls;

      if (String(calls[calls.length - 1]![0]) !== siteId) {
        return;
      }

      afterHealthRead = null;
      await landing();
    };
  }

  function stateOf(siteId: string): SiteState {
    return stateOfEverySite().find((state: SiteState): boolean => {
      return state.site === findSite(siteId).name;
    })!;
  }

  interface JobRuns {
    // The sites each run of the project's job rolled up, in order.
    runs: Array<Array<string>>;
    // Every rollup from here, in a run or not.
    rollups: number;
  }

  // Runs the project's jobs until none waits.
  async function runJobsFromHere(): Promise<JobRuns> {
    const runsBefore: number = rolledUpByRun.length;
    const rollupsBefore: number = spies.rollups.mock.calls.length;

    await runJobs();

    return {
      runs: rolledUpByRun.slice(runsBefore),
      rollups: spies.rollups.mock.calls.length - rollupsBefore,
    };
  }

  // Each run rolled each site up once, and the change rolled none up of its own.
  function expectOnlyTheJobRolledSitesUp(jobRuns: JobRuns): void {
    for (const run of jobRuns.runs) {
      expect(new Set(run).size).toBe(run.length);
    }

    expect(
      jobRuns.runs.reduce((total: number, run: Array<string>): number => {
        return total + run.length;
      }, 0),
    ).toBe(jobRuns.rollups);
  }

  it("a maintenance window that starts on the site: one transition, one alert, and the job after rolls it up", async () => {
    await storeOneGoesOffline();

    jest
      .spyOn(NetworkSiteService, "getSubtreeSiteIds")
      .mockImplementation((async (data: {
        siteIds: Array<ObjectID>;
      }): Promise<Set<string>> => {
        return new Set<string>(
          data.siteIds.flatMap((siteId: ObjectID): Array<string> => {
            return [siteId.toString(), ...descendantsOf(siteId.toString())];
          }),
        );
      }) as never);

    whileTheJobRollsUp(STORE_IDS[0]!, async (): Promise<void> => {
      world.maintainedSiteIds.add(STORE_IDS[0]!);

      await NetworkSiteService.recomputeRollupsAfterMaintenanceChange({
        projectId: PROJECT_ID,
        siteIds: [new ObjectID(STORE_IDS[0]!)],
      });
    });

    const jobRuns: JobRuns = await runJobsFromHere();

    expect(afterHealthRead).toBeNull();

    // A maintained store keeps its own devices: one alert, offline once.
    expect(stateOf(STORE_IDS[0]!).alerts).toEqual([
      "Network site Store 1 is Offline (open)",
    ]);
    expect(stateOf(STORE_IDS[0]!).timeline).toEqual([
      "Operational",
      "Offline (open)",
    ]);
    // The sites above it leave its devices out while the window runs.
    expect(findSite(ROOT_ID).currentMonitorStatusId).toBe(
      OPERATIONAL_STATUS_ID,
    );

    expectEverySiteConsistent();
    expect(stateOfEverySite().map(siteStatus)).toEqual(
      Object.entries(await statusesFromScratch()).map(siteStatusEntry),
    );

    // The job the window queued ran after this one, and rolled the store up again.
    expect(jobRuns.runs).toHaveLength(2);
    expect(jobRuns.runs[1]).toContain(STORE_IDS[0]);
    expectOnlyTheJobRolledSitesUp(jobRuns);
  });

  it("a rollup policy edited on the site: the job after rolls it up under the new policy, with one alert", async () => {
    await storeOneGoesOffline();

    // The edited site's project, as onUpdateSuccess reads it.
    jest
      .spyOn(NetworkSiteService, "findBy")
      .mockResolvedValue([siteRow(findSite(STORE_IDS[0]!))] as never);

    whileTheJobRollsUp(STORE_IDS[0]!, async (): Promise<void> => {
      const store: WorldSite = findSite(STORE_IDS[0]!);
      store.healthRollupPolicy = SiteHealthRollupPolicy.PercentThreshold;
      store.offlineThresholdPercent = 60;

      await (NetworkSiteService as any).onUpdateSuccess(
        {
          updateBy: {
            query: { _id: STORE_IDS[0] },
            data: {
              healthRollupPolicy: SiteHealthRollupPolicy.PercentThreshold,
              offlineThresholdPercent: 60,
            },
            props: { tenantId: PROJECT_ID },
          },
          carryForward: null,
        },
        [new ObjectID(STORE_IDS[0]!)],
      );
    });

    const jobRuns: JobRuns = await runJobsFromHere();

    expect(afterHealthRead).toBeNull();

    /*
     * The run the edit landed in wrote the store from the policy it had
     * read; the job after it, from the new one: one of two devices offline
     * is under 60%, so the store is degraded. One alert all along.
     */
    expect(stateOf(STORE_IDS[0]!).alerts).toEqual([
      "Network site Store 1 is Offline (open)",
    ]);
    expect(stateOf(STORE_IDS[0]!).timeline).toEqual([
      "Operational",
      "Offline",
      "Degraded (open)",
    ]);

    expectEverySiteConsistent();
    expect(stateOfEverySite().map(siteStatus)).toEqual(
      Object.entries(await statusesFromScratch()).map(siteStatusEntry),
    );

    // The edit queued the job after this one.
    expect(jobRuns.runs).toHaveLength(2);
    expect(jobRuns.runs[1]).toContain(STORE_IDS[0]);
    expectOnlyTheJobRolledSitesUp(jobRuns);
  });

  /*
   * The stale-rollup sweep marks a project's stale sites due, with one mark
   * (RecomputeStaleRollups, whose own suite pins that it rolls none up
   * itself). Its mark landing while the job rolls one of those sites up is
   * rolled up by the job after it.
   */
  it("the stale sweep marking the site due: one open timeline row and one alert, and the job after rolls it up", async () => {
    await storeOneGoesOffline();

    let marked: boolean | null = null;

    whileTheJobRollsUp(STORE_IDS[0]!, async (): Promise<void> => {
      marked = await NetworkSiteRollupQueue.markDue({
        projectId: PROJECT_ID,
        siteIds: [new ObjectID(STORE_IDS[0]!), new ObjectID(ROOT_ID)],
      });
    });

    const jobRuns: JobRuns = await runJobsFromHere();

    expect(afterHealthRead).toBeNull();
    expect(marked).toBe(true);

    expect(stateOf(STORE_IDS[0]!).alerts).toEqual([
      "Network site Store 1 is Offline (open)",
    ]);
    expect(stateOf(STORE_IDS[0]!).timeline).toEqual([
      "Operational",
      "Offline (open)",
    ]);

    expectEverySiteConsistent();
    expect(stateOfEverySite().map(siteStatus)).toEqual(
      Object.entries(await statusesFromScratch()).map(siteStatusEntry),
    );

    expect(jobRuns.runs).toHaveLength(2);
    expect(jobRuns.runs[1]).toEqual(
      expect.arrayContaining([STORE_IDS[0], ROOT_ID]),
    );
    expectOnlyTheJobRolledSitesUp(jobRuns);
  });
});

function siteStatus(state: SiteState): string {
  return `${state.site}: ${state.status}`;
}

function siteStatusEntry(entry: [string, string]): string {
  return `${entry[0]}: ${entry[1]}`;
}
