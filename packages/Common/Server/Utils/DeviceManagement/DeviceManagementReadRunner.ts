import DeviceManagementConnection from "../../../Models/DatabaseModels/DeviceManagementConnection";
import ManagedDevice from "../../../Models/DatabaseModels/ManagedDevice";
import ManagedDeviceApp from "../../../Models/DatabaseModels/ManagedDeviceApp";
import { MANAGED_DEVICE_APPS_READ_INTERVAL_IN_HOURS } from "../../../Types/DeviceManagement/DeviceManagementConnectionSettings";
import {
  DeviceManagementReadStatus,
  DeviceManagementReadSummary,
  MAX_DEVICE_MANAGEMENT_READ_WARNINGS,
  readDeviceManagementReadSummary,
} from "../../../Types/DeviceManagement/DeviceManagementReadSummary";
import { getDeviceManagementProviderTitle } from "../../../Types/DeviceManagement/DeviceManagementProvider";
import {
  ManagedDevicePlatform,
  readManagedDevicePlatform,
} from "../../../Types/DeviceManagement/ManagedDevicePlatform";
import {
  ManagedDeviceStatus,
  getManagedDeviceStatus,
} from "../../../Types/DeviceManagement/ManagedDeviceStatus";
import { DeviceManagementConnectionReadOutcome } from "../../../Types/DeviceManagement/DeviceManagementConnectionReading";
import RecordActorType from "../../../Types/Database/RecordActor";
import { JSONObject } from "../../../Types/JSON";
import { LlmConnectionFailureKind } from "../../../Types/LlmObservability/LlmConnectionTest";
import ObjectID from "../../../Types/ObjectID";
import DeviceManagementConnectionService from "../../Services/DeviceManagementConnectionService";
import ManagedDeviceAppService from "../../Services/ManagedDeviceAppService";
import ManagedDeviceService, {
  ManagedDeviceColumnsWrite,
} from "../../Services/ManagedDeviceService";
import QueryHelper from "../../Types/Database/QueryHelper";
import Select from "../../Types/Database/Select";
import DataSourceHttpFetch from "../DataSource/HttpFetch";
import LlmConnectionPullRunner from "../LlmObservability/LlmConnectionPullRunner";
import LlmProviderError from "../LlmObservability/LlmProviderError";
import logger from "../Logger";
import DeviceManagementConnectorRegistry from "./DeviceManagementConnectorRegistry";
import DeviceManagementScheduler from "./DeviceManagementScheduler";
import {
  DeviceManagementBudgetSpent,
  DeviceManagementFleetRead,
  DeviceManagementPullState,
  DeviceManagementSession,
  DeviceManagementSettings,
  DeviceManagementTransport,
  ProviderApp,
  ProviderDevice,
  ProviderGroup,
  getDeviceManagementSecretValues,
  readDeviceManagementPullState,
} from "./DeviceManagementTypes";
import ManagedDeviceInventory, {
  MANAGED_DEVICE_INVENTORY_SELECT,
  ManagedDeviceInventoryOutcome,
  ManagedDeviceInventoryRecordInput,
} from "./ManagedDeviceInventory";
import ManagedDeviceCheckInMetrics, {
  MANAGED_DEVICE_CHECK_IN_SELECT,
  ManagedDeviceCheckInOutcome,
  ManagedDeviceCheckInRecordInput,
} from "./ManagedDeviceCheckInMetrics";
import DeviceManagementConnectionReadMetrics, {
  DeviceManagementConnectionReadRecord,
} from "./DeviceManagementConnectionReadMetrics";
import {
  ManagedDeviceAppSyncPlan,
  ManagedDeviceCreate,
  ManagedDeviceSyncPlan,
  ManagedDeviceUpdate,
  StoredManagedDevice,
  planManagedDeviceAppSync,
  planManagedDeviceSync,
  toStoredManagedDevice,
  toStoredManagedDeviceApp,
} from "./ManagedDeviceSync";

/*
 * ONE READ OF ONE DEVICE MANAGEMENT CONNECTION.
 *
 * The worker runs it for every connection that is due (Workers job
 * DeviceManagementConnection:Read); "Read now" queues it at once. A read:
 *
 *   1. holds to the project's plan: a reseller plan without telemetry
 *      features reads nothing, and nor does an installation that turned
 *      telemetry ingestion off;
 *   2. reads the fleet through the SSRF-guarded fetch: who the key is, the
 *      devices, their groups, and the check-ins since the last window -
 *      then, one by one and while its budget lasts, the check-in of a
 *      device no window had (once a day at most per device), and the
 *      battery of a device whose service says one only of a device asked
 *      about alone, once it has checked in since it was last asked
 *      (getBatteryLookups, #10287: Intune's iPhones and iPads);
 *   3. writes what changed (ManagedDeviceSync): new devices, changed ones,
 *      devices that left the list (marked removed, never from a list cut
 *      short), devices back on it, and devices gone 30 days (deleted, after
 *      their hosts are let go). The stored devices are read once, a page at
 *      a time along the connection's index, and the stages after read them
 *      as written, never the database (#12378);
 *   4. reads the installed apps of the devices that are due - every
 *      MANAGED_DEVICE_APPS_READ_INTERVAL_IN_HOURS, oldest first, at most
 *      MAX_APP_DEVICES_PER_READ a read (fewer for a service whose API has a
 *      daily quota: maxAppDevicesPerRead) and while the budget lasts - and
 *      writes what changed on each;
 *   5. gives each device its host in Inventory (ManagedDeviceInventory):
 *      one host per device, shared with its apps' or agent's telemetry. A
 *      failure there is a warning on the read, never its failure;
 *   6. writes how long since each device checked in, as a metric a monitor
 *      alerts on per device (ManagedDeviceCheckInMetrics, #9835) - only
 *      when it read every check-in up to its end, so no age is too old. A
 *      failure there is a warning too;
 *   7. writes how long since a read of the connection itself worked - 0
 *      now, or how long when this one failed, with why - which the
 *      connection's own monitor alerts on once it stops reading
 *      (DeviceManagementConnectionReadMetrics, #10006). A failure there is
 *      a warning as well;
 *   8. records the outcome on the connection: when it read, what it found,
 *      the error with the key removed, where the check-ins got to and when
 *      it reads next.
 *
 * A failure never escapes as anything but a recorded outcome, and the
 * bookkeeping write is itself guarded, so one tenant's trouble never stops
 * the others.
 */

// One read stops after this many API calls, or this long.
export const DEVICE_MANAGEMENT_READ_MAX_REQUESTS: number = 1500;
export const DEVICE_MANAGEMENT_READ_MAX_DURATION_MS: number = 6 * 60 * 1000;
// The most devices whose apps one read reads (one request each, at least).
export const MAX_APP_DEVICES_PER_READ: number = 300;
// The most devices one read asks about one by one for their check-in.
export const MAX_CHECK_IN_LOOKUPS_PER_READ: number = 50;
// A device no window had is asked about on its own again this long after.
export const CHECK_IN_LOOKUP_INTERVAL_MS: number = 24 * 60 * 60 * 1000;
/*
 * How far back the first read's check-in window reaches, and the most any
 * window does: a device that has not checked in for longer is asked about
 * on its own.
 */
export const CHECK_IN_WINDOW_MAX_MS: number = 30 * 24 * 60 * 60 * 1000;
// Each window starts this long before the last one ended, so none is missed.
export const CHECK_IN_WINDOW_OVERLAP_MS: number = 5 * 60 * 1000;
// After a failure the next read waits at least this long.
const RETRY_AFTER_FAILURE_MS: number = 15 * 60 * 1000;
// After a refused key, the next read waits this long.
const RETRY_AFTER_REFUSED_KEY_MS: number = 60 * 60 * 1000;
// A read that stopped part way carries on this soon.
const CONTINUE_AFTER_MS: number = 60 * 1000;
// A read that was rate limited carries on no sooner than this.
const CONTINUE_AFTER_RATE_LIMIT_MS: number = 5 * 60 * 1000;
// A plan or installation without telemetry is asked again a day later.
const RETRY_AFTER_PLAN_MS: number = 24 * 60 * 60 * 1000;
// Devices read from the database per page.
const DEVICE_PAGE_SIZE: number = 1000;

/*
 * What a read reads of each device of its connection, once (#12378): what
 * its plan compares and its apps read, with what its Inventory and
 * check-in stages read, since it hands them the same devices.
 */
const FLEET_DEVICE_SELECT: Select<ManagedDevice> = {
  ...MANAGED_DEVICE_INVENTORY_SELECT,
  ...MANAGED_DEVICE_CHECK_IN_SELECT,
  _id: true,
  projectId: true,
  connectionId: true,
  providerDeviceId: true,
  platform: true,
  deviceName: true,
  alias: true,
  serialNumber: true,
  imei: true,
  manufacturer: true,
  brand: true,
  model: true,
  osVersion: true,
  buildNumber: true,
  securityPatchLevel: true,
  agentVersion: true,
  providerState: true,
  lastCheckInAt: true,
  groupId: true,
  groupName: true,
  groupPath: true,
  isKioskMode: true,
  batteryLevel: true,
  ipAddresses: true,
  macAddress: true,
  details: true,
  provisionedAt: true,
  removedAt: true,
  appsReadAt: true,
  inventoryItemId: true,
  inventoryMatch: true,
  inventoryAttributes: true,
  isInventoryItemArchivedOnRemoval: true,
};

export const INVENTORY_NOT_RECORDED_WARNING: string =
  "The devices' hosts in Inventory could not be updated this time: the next read tries again.";
export const APPS_NOT_READ_WARNING: string =
  "Some devices' apps could not be read this time: the next read tries again.";
export const CHECK_INS_NOT_RECORDED_WARNING: string =
  "How long since each device checked in could not be recorded this time, so its alerts have nothing new to read: the next read tries again.";
export const CONNECTION_READ_NOT_RECORDED_WARNING: string =
  "How this read went could not be recorded for the connection's own alert this time: the next read tries again.";
export const BATTERIES_NOT_READ_WARNING: string =
  "Some devices' battery levels could not be read this time: the next read tries again.";

/*
 * The most devices one read asks about one by one for their battery
 * (#10287): a service whose device list says no battery (Intune) says a
 * device's only when asked about it alone, one request each.
 */
export const MAX_BATTERY_LOOKUPS_PER_READ: number = 200;

/*
 * Where a device's details keep the check-in its battery was asked at
 * (#10287), as an ISO time. A device reports a new battery level when it
 * checks in, so it is asked again once it has checked in since - and one
 * not asked when it was due, the read's budget spent or its service busy,
 * is asked at the next read.
 */
export const BATTERY_READ_AT_CHECK_IN_DETAIL: string = "batteryReadAtCheckIn";

export interface DeviceManagementReadDependencies {
  transport?: DeviceManagementTransport | undefined;
  now?: (() => Date) | undefined;
  sleep?: ((milliseconds: number) => Promise<void>) | undefined;
  random?: (() => number) | undefined;
  // Test seam for whether the project may read telemetry.
  isTelemetryAllowed?: ((projectId: ObjectID) => Promise<boolean>) | undefined;
  // Test seam for the hosts in Inventory.
  recordInventory?:
    | ((
        data: ManagedDeviceInventoryRecordInput,
      ) => Promise<ManagedDeviceInventoryOutcome>)
    | undefined;
  // Test seam for the devices' check-in readings.
  recordCheckIns?:
    | ((
        data: ManagedDeviceCheckInRecordInput,
      ) => Promise<ManagedDeviceCheckInOutcome>)
    | undefined;
  // Test seam for the connection's own reading (#10006).
  recordConnectionReadings?:
    | ((
        records: ReadonlyArray<DeviceManagementConnectionReadRecord>,
      ) => Promise<number>)
    | undefined;
}

// What a read's apps came to.
interface AppsReadOutcome {
  // Devices whose apps were read and written.
  read: number;
  // Devices whose apps are due but were not read this time.
  waiting: number;
  // Whether a device's apps could not be read or written.
  failed: boolean;
  /*
   * Whether the devices that wait may be read soon: false when the
   * service's own cap or a refusal held them, which a minute does not change.
   */
  mayCarryOn: boolean;
}

export interface DeviceManagementReadOutcome {
  status: DeviceManagementReadStatus | "skipped";
  summary?: DeviceManagementReadSummary | undefined;
  error?: string | undefined;
}

/*
 * Where a read's check-in window starts: where the last one ended (less an
 * overlap, so a check-in on the edge is not missed), never further back
 * than CHECK_IN_WINDOW_MAX_MS. Pure.
 */
export function getCheckInWindowStart(data: {
  state: DeviceManagementPullState;
  now: Date;
}): Date {
  const earliest: number = data.now.getTime() - CHECK_IN_WINDOW_MAX_MS;
  const cursor: number = data.state.checkInCursor
    ? Date.parse(data.state.checkInCursor)
    : NaN;

  if (!Number.isFinite(cursor)) {
    return new Date(earliest);
  }

  return new Date(
    Math.max(
      earliest,
      Math.min(cursor, data.now.getTime()) - CHECK_IN_WINDOW_OVERLAP_MS,
    ),
  );
}

/*
 * The devices whose check-in to ask about one by one: listed now, with no
 * check-in known (stored or in this read's window), and not asked about
 * within CHECK_IN_LOOKUP_INTERVAL_MS - at most MAX_CHECK_IN_LOOKUPS_PER_READ,
 * the ones asked longest ago (or never) first. Pure.
 */
export function getCheckInLookups(data: {
  listedDeviceIds: Array<string>;
  knownCheckIns: ReadonlySet<string>;
  lookups: Record<string, string>;
  now: Date;
}): Array<string> {
  const due: Array<{ id: string; askedAt: number }> = [];

  for (const id of data.listedDeviceIds) {
    if (data.knownCheckIns.has(id)) {
      continue;
    }

    const askedAt: number = data.lookups[id]
      ? Date.parse(data.lookups[id]!)
      : NaN;

    if (
      Number.isFinite(askedAt) &&
      data.now.getTime() - askedAt < CHECK_IN_LOOKUP_INTERVAL_MS
    ) {
      continue;
    }

    due.push({ id, askedAt: Number.isFinite(askedAt) ? askedAt : 0 });
  }

  return due
    .sort((left: { askedAt: number }, right: { askedAt: number }): number => {
      return left.askedAt - right.askedAt;
    })
    .slice(0, MAX_CHECK_IN_LOOKUPS_PER_READ)
    .map((entry: { id: string }): string => {
      return entry.id;
    });
}

/*
 * The devices whose battery to ask about one by one (#10287), for a
 * service that says a battery only of a device asked about alone: listed
 * now, of a platform it says one for, with a check-in, and asked at an
 * older check-in or never - never asked first, then the ones asked at the
 * oldest check-in - at most MAX_BATTERY_LOOKUPS_PER_READ. Pure.
 */
export function getBatteryLookups(data: {
  devices: ReadonlyArray<{
    providerDeviceId: string;
    platform: ManagedDevicePlatform;
  }>;
  readsBatteryOf: (device: { platform: ManagedDevicePlatform }) => boolean;
  // When each device's battery was last asked about, at which check-in (ISO).
  askedAtCheckIns: ReadonlyMap<string, string>;
  // Each device's newest check-in this read knows.
  checkIns: ReadonlyMap<string, Date>;
}): Array<string> {
  const due: Array<{ id: string; askedAt: number }> = [];
  const seen: Set<string> = new Set<string>();

  for (const device of data.devices) {
    if (
      seen.has(device.providerDeviceId) ||
      !data.readsBatteryOf({ platform: device.platform })
    ) {
      continue;
    }

    seen.add(device.providerDeviceId);

    const checkIn: Date | undefined = data.checkIns.get(
      device.providerDeviceId,
    );

    // A device that never checked in has said nothing to ask about.
    if (!checkIn) {
      continue;
    }

    const askedAtCheckIn: string | undefined = data.askedAtCheckIns.get(
      device.providerDeviceId,
    );
    const askedAt: number = askedAtCheckIn ? Date.parse(askedAtCheckIn) : NaN;

    if (Number.isFinite(askedAt) && askedAt >= checkIn.getTime()) {
      continue;
    }

    due.push({
      id: device.providerDeviceId,
      askedAt: Number.isFinite(askedAt) ? askedAt : 0,
    });
  }

  return due
    .sort((left: { askedAt: number }, right: { askedAt: number }): number => {
      return left.askedAt - right.askedAt;
    })
    .slice(0, MAX_BATTERY_LOOKUPS_PER_READ)
    .map((entry: { id: string }): string => {
      return entry.id;
    });
}

/*
 * The devices whose apps are due: enrolled, never read or read
 * MANAGED_DEVICE_APPS_READ_INTERVAL_IN_HOURS ago, the longest ago first.
 * Pure.
 */
export function getAppsDueDevices<
  T extends { id: string; appsReadAt: Date | null; isRemoved: boolean },
>(devices: Array<T>, now: Date): Array<T> {
  const intervalMs: number =
    MANAGED_DEVICE_APPS_READ_INTERVAL_IN_HOURS * 60 * 60 * 1000;

  return devices
    .filter((device: T): boolean => {
      return (
        !device.isRemoved &&
        (!device.appsReadAt ||
          now.getTime() - device.appsReadAt.getTime() >= intervalMs)
      );
    })
    .sort((left: T, right: T): number => {
      return (
        (left.appsReadAt ? left.appsReadAt.getTime() : 0) -
        (right.appsReadAt ? right.appsReadAt.getTime() : 0)
      );
    });
}

export default class DeviceManagementReadRunner {
  // When a connection that just read is read next.
  public static nextPullAt(data: {
    now: Date;
    intervalInMinutes: number;
    outcome: DeviceManagementReadStatus;
    failureKind?: LlmConnectionFailureKind | undefined;
    wasRateLimited?: boolean | undefined;
  }): Date {
    const interval: number = Math.max(1, data.intervalInMinutes) * 60 * 1000;

    if (data.outcome === "partial") {
      return new Date(
        data.now.getTime() +
          Math.min(
            interval,
            data.wasRateLimited
              ? CONTINUE_AFTER_RATE_LIMIT_MS
              : CONTINUE_AFTER_MS,
          ),
      );
    }

    if (data.outcome === "failed") {
      const wait: number =
        data.failureKind === LlmConnectionFailureKind.Authentication ||
        data.failureKind === LlmConnectionFailureKind.Permission
          ? RETRY_AFTER_REFUSED_KEY_MS
          : Math.max(interval, RETRY_AFTER_FAILURE_MS);

      return new Date(data.now.getTime() + wait);
    }

    return new Date(data.now.getTime() + interval);
  }

  public static async run(
    connectionId: ObjectID,
    dependencies: DeviceManagementReadDependencies = {},
  ): Promise<DeviceManagementReadOutcome> {
    const clock: () => Date =
      dependencies.now ||
      ((): Date => {
        return new Date();
      });
    const now: Date = clock();
    const startedAt: number = Date.now();

    const connection: DeviceManagementConnection | null =
      await DeviceManagementConnectionService.findOneById({
        id: connectionId,
        select: {
          _id: true,
          projectId: true,
          name: true,
          provider: true,
          config: true,
          secrets: true,
          isEnabled: true,
          pullState: true,
          lastPullResult: true,
          createdAt: true,
          lastSuccessfulPullAt: true,
        },
        props: { isRoot: true },
      });

    if (!connection || !connection.projectId || !connection.isEnabled) {
      return { status: "skipped" };
    }

    const projectId: ObjectID = connection.projectId;
    const interval: number = DeviceManagementScheduler.intervalOf(connection);
    const previous: DeviceManagementReadSummary | undefined =
      readDeviceManagementReadSummary(connection.lastPullResult);
    const providerTitle: string = getDeviceManagementProviderTitle(
      connection.provider,
    );

    const isAllowed: (projectId: ObjectID) => Promise<boolean> =
      dependencies.isTelemetryAllowed ||
      ((id: ObjectID): Promise<boolean> => {
        return LlmConnectionPullRunner.isTelemetryAllowed(id);
      });

    if (!(await isAllowed(projectId))) {
      const message: string =
        "Importing devices is not part of this project's plan, or telemetry ingestion is turned off.";

      await DeviceManagementReadRunner.record(connection.id!, {
        lastPulledAt: now,
        lastError: message,
        nextPullAt: new Date(now.getTime() + RETRY_AFTER_PLAN_MS),
      });

      return { status: "skipped", error: message };
    }

    let settings: DeviceManagementSettings | null = null;

    try {
      settings =
        await DeviceManagementConnectionService.getDeviceManagementSettings(
          connection,
        );

      const session: DeviceManagementSession =
        DeviceManagementConnectorRegistry.getConnector(
          settings.provider,
        ).openSession(settings, {
          transport:
            dependencies.transport ||
            DataSourceHttpFetch.fetch.bind(DataSourceHttpFetch),
          now: clock,
          sleep: dependencies.sleep,
          random: dependencies.random,
          maxRequests: DEVICE_MANAGEMENT_READ_MAX_REQUESTS,
          maxDurationMs: DEVICE_MANAGEMENT_READ_MAX_DURATION_MS,
        });

      const state: DeviceManagementPullState = readDeviceManagementPullState(
        connection.pullState,
      );

      const fleet: DeviceManagementFleetRead = await session.readFleet({
        checkInSince: getCheckInWindowStart({ state, now }),
      });

      const warnings: Array<string> = [...fleet.warnings];
      const stored: Array<ManagedDevice> =
        await DeviceManagementReadRunner.loadDevices({
          projectId,
          connectionId: connection.id!,
        });
      const storedDevices: Array<StoredManagedDevice> = stored.map(
        (row: ManagedDevice): StoredManagedDevice => {
          return toStoredManagedDevice(row);
        },
      );

      // The newest check-in known per device: stored, then this read's.
      const checkIns: Map<string, Date> = new Map<string, Date>();

      for (const checkIn of fleet.checkIns) {
        checkIns.set(checkIn.providerDeviceId, checkIn.lastCheckInAt);
      }

      const knownCheckIns: Set<string> = new Set<string>(checkIns.keys());

      for (const device of storedDevices) {
        if (device.lastCheckInAt) {
          knownCheckIns.add(device.providerDeviceId);
        }
      }

      // A device no window had: asked about on its own, a few a read.
      const lookups: Record<string, string> = {};
      const listedIds: Array<string> = fleet.devices.map(
        (device: { providerDeviceId: string }): string => {
          return device.providerDeviceId;
        },
      );

      for (const id of listedIds) {
        if (state.checkInLookups?.[id]) {
          lookups[id] = state.checkInLookups[id]!;
        }
      }

      let isPartial: boolean = !fleet.isDeviceListComplete;

      /*
       * Only for a service that answers one device's check-in on its own:
       * another one's device list said every check-in it knows.
       */
      const readCheckIn: ((id: string) => Promise<Date | null>) | undefined =
        session.readCheckIn ? session.readCheckIn.bind(session) : undefined;

      for (const id of readCheckIn
        ? getCheckInLookups({
            listedDeviceIds: listedIds,
            knownCheckIns,
            lookups,
            now,
          })
        : []) {
        if (!session.hasBudgetFor(1)) {
          isPartial = true;
          break;
        }

        try {
          const lastCheckIn: Date | null = await readCheckIn!(id);
          lookups[id] = now.toISOString();

          if (lastCheckIn) {
            checkIns.set(id, lastCheckIn);
          }
        } catch (error) {
          if (error instanceof DeviceManagementBudgetSpent) {
            isPartial = true;
            break;
          }

          throw error;
        }
      }

      /*
       * The batteries a service says only of a device asked about alone
       * (#10287: Intune's iPhones and iPads), before the devices are
       * written: each device's battery as last asked, and anew for those
       * that checked in since.
       */
      if (
        session.readsBatteryOf &&
        session.readBatteryLevel &&
        !(await DeviceManagementReadRunner.readBatteries({
          session,
          fleet,
          storedDevices,
          checkIns,
        }))
      ) {
        warnings.push(BATTERIES_NOT_READ_WARNING);
      }

      const groups: Map<string, ProviderGroup> = new Map<
        string,
        ProviderGroup
      >();

      for (const group of fleet.groups) {
        groups.set(group.id, group);
      }

      const plan: ManagedDeviceSyncPlan = planManagedDeviceSync({
        stored: storedDevices,
        devices: fleet.devices,
        groups,
        isGroupListComplete: fleet.isGroupListComplete,
        isDeviceListComplete: fleet.isDeviceListComplete,
        checkIns,
        now,
      });

      /*
       * The connection's devices as the plan left them, which the stages
       * after it read instead of the database (#12378).
       */
      const devices: Array<ManagedDevice> =
        await DeviceManagementReadRunner.applyDevicePlan({
          projectId,
          connectionId: connection.id!,
          plan,
          stored,
          now,
        });

      // The installed apps of the devices that are due.
      const apps: AppsReadOutcome = await DeviceManagementReadRunner.readApps({
        projectId,
        connectionId: connection.id!,
        session,
        enterpriseId: fleet.enterpriseId,
        devices,
        now,
      });

      if (apps.failed) {
        warnings.push(APPS_NOT_READ_WARNING);
      }

      /*
       * Devices whose apps wait carry the read on soon, unless what held
       * them will not be different in a minute: the service's own cap (a
       * daily quota) or a refusal, which the next scheduled read meets.
       */
      if (apps.waiting > 0 && apps.mayCarryOn) {
        isPartial = true;
      }

      if (!fleet.checkInWindowEnd) {
        isPartial = true;
      }

      // Each device's host in Inventory.
      let inventory: ManagedDeviceInventoryOutcome | undefined = undefined;

      try {
        inventory = await (
          dependencies.recordInventory ||
          ((
            data: ManagedDeviceInventoryRecordInput,
          ): Promise<ManagedDeviceInventoryOutcome> => {
            return ManagedDeviceInventory.record(data);
          })
        )({
          projectId,
          connectionId: connection.id!,
          provider: settings.provider,
          now,
          devices,
          isConnectionThere: (): Promise<boolean> => {
            return DeviceManagementReadRunner.isConnectionThere(connection.id!);
          },
        });
      } catch (error) {
        logger.error(
          `Device management connection ${connection.id!.toString()}: its devices' hosts in Inventory could not be updated: ${
            error instanceof Error ? error.message : String(error)
          }`,
        );
        warnings.push(INVENTORY_NOT_RECORDED_WARNING);
      }

      /*
       * How long since each device checked in, as a metric a monitor reads
       * (#9835): only after a read that read the whole device list and
       * every check-in up to its end, at that end, when every device's last
       * check-in is known. A read cut short says nothing rather than an age
       * too old - a device a list cut short left out keeps the check-in of
       * an older read - and the readings before it are still in the
       * monitor's window.
       */
      if (fleet.isDeviceListComplete && fleet.checkInWindowEnd) {
        try {
          await (
            dependencies.recordCheckIns ||
            ((
              data: ManagedDeviceCheckInRecordInput,
            ): Promise<ManagedDeviceCheckInOutcome> => {
              return ManagedDeviceCheckInMetrics.record(data);
            })
          )({
            projectId,
            connectionId: connection.id!,
            provider: settings.provider,
            asOf: fleet.checkInWindowEnd,
            devices,
          });
        } catch (error) {
          logger.error(
            `Device management connection ${connection.id!.toString()}: its devices' check-ins could not be recorded: ${
              error instanceof Error ? error.message : String(error)
            }`,
          );
          warnings.push(CHECK_INS_NOT_RECORDED_WARNING);
        }
      }

      // Online and offline, as the devices stand after this read.
      let onlineCount: number = 0;
      let offlineCount: number = 0;
      const storedCheckIns: Map<string, Date> = new Map<string, Date>();

      for (const device of storedDevices) {
        if (device.lastCheckInAt) {
          storedCheckIns.set(device.providerDeviceId, device.lastCheckInAt);
        }
      }

      for (const device of fleet.devices) {
        const read: Date | undefined = checkIns.get(device.providerDeviceId);
        const known: Date | undefined = storedCheckIns.get(
          device.providerDeviceId,
        );
        const status: ManagedDeviceStatus = getManagedDeviceStatus({
          providerState: device.state,
          lastCheckInAt:
            read && known
              ? new Date(Math.max(read.getTime(), known.getTime()))
              : read || known || null,
          provider: settings.provider,
          platform: device.platform,
          now,
        });

        if (status === ManagedDeviceStatus.Online) {
          onlineCount++;
        } else if (status === ManagedDeviceStatus.Offline) {
          offlineCount++;
        }
      }

      const status: DeviceManagementReadStatus = isPartial
        ? "partial"
        : "success";

      // The connection's own reading: it read, so nothing is overdue (#10006).
      if (
        !(await DeviceManagementReadRunner.recordConnectionReading({
          dependencies,
          connection,
          interval,
          outcome:
            status === "partial"
              ? DeviceManagementConnectionReadOutcome.Partial
              : DeviceManagementConnectionReadOutcome.Success,
          now,
        }))
      ) {
        warnings.push(CONNECTION_READ_NOT_RECORDED_WARNING);
      }

      const summary: DeviceManagementReadSummary = {
        status,
        tenant: settings.config.tenant,
        ...(fleet.role ? { role: fleet.role } : {}),
        deviceCount: fleet.devices.length,
        onlineCount,
        offlineCount,
        addedCount: plan.creates.length,
        changedCount: plan.updates.filter(
          (update: { isCounted: boolean }): boolean => {
            return update.isCounted;
          },
        ).length,
        removedCount: plan.removals.length,
        groupCount: fleet.groups.length,
        matchedHostCount: inventory
          ? inventory.matchedHostCount
          : previous?.matchedHostCount || 0,
        appsReadDeviceCount: apps.read,
        appsWaitingDeviceCount: apps.waiting,
        isDeviceListComplete: fleet.isDeviceListComplete,
        requestCount: session.getRequestCount(),
        wasRateLimited: session.wasRateLimited(),
        warnings: warnings.slice(0, MAX_DEVICE_MANAGEMENT_READ_WARNINGS),
        durationMs: Date.now() - startedAt,
        finishedAt: clock().toISOString(),
      };

      const nextState: DeviceManagementPullState = {
        ...(fleet.checkInWindowEnd
          ? { checkInCursor: fleet.checkInWindowEnd.toISOString() }
          : state.checkInCursor
            ? { checkInCursor: state.checkInCursor }
            : {}),
        ...(Object.keys(lookups).length > 0 ? { checkInLookups: lookups } : {}),
      };

      await DeviceManagementReadRunner.record(connection.id!, {
        lastPulledAt: now,
        lastSuccessfulPullAt: now,
        lastError: null,
        lastPullResult: summary as unknown as JSONObject,
        pullState: nextState as unknown as JSONObject,
        nextPullAt: DeviceManagementReadRunner.nextPullAt({
          now,
          intervalInMinutes: interval,
          outcome: status,
          wasRateLimited: summary.wasRateLimited,
        }),
      });

      return { status, summary };
    } catch (error) {
      const failure: LlmProviderError = LlmProviderError.from({
        error:
          error instanceof DeviceManagementBudgetSpent
            ? new LlmProviderError({
                message: `${providerTitle} took longer to read than one read may take.`,
                kind: LlmConnectionFailureKind.Unavailable,
              })
            : error,
        step: "read",
        providerTitle: providerTitle,
        secretValues: settings ? getDeviceManagementSecretValues(settings) : [],
      });

      const summary: DeviceManagementReadSummary = {
        status: "failed",
        tenant: previous?.tenant || settings?.config.tenant || "",
        ...(previous?.role ? { role: previous.role } : {}),
        deviceCount: previous?.deviceCount || 0,
        onlineCount: previous?.onlineCount || 0,
        offlineCount: previous?.offlineCount || 0,
        addedCount: 0,
        changedCount: 0,
        removedCount: 0,
        groupCount: previous?.groupCount || 0,
        matchedHostCount: previous?.matchedHostCount || 0,
        appsReadDeviceCount: 0,
        appsWaitingDeviceCount: previous?.appsWaitingDeviceCount || 0,
        isDeviceListComplete: false,
        requestCount: 0,
        wasRateLimited: failure.kind === LlmConnectionFailureKind.RateLimited,
        warnings: [],
        failureKind: failure.kind,
        durationMs: Date.now() - startedAt,
        finishedAt: clock().toISOString(),
      };

      /*
       * The connection's own reading: how long since a read of it worked,
       * and why this one did not (#10006).
       */
      if (
        !(await DeviceManagementReadRunner.recordConnectionReading({
          dependencies,
          connection,
          interval,
          outcome: DeviceManagementConnectionReadOutcome.Failed,
          failureKind: failure.kind,
          lastError: failure.message,
          now,
        }))
      ) {
        summary.warnings = [CONNECTION_READ_NOT_RECORDED_WARNING];
      }

      await DeviceManagementReadRunner.record(connection.id!, {
        lastPulledAt: now,
        lastError: failure.message,
        lastPullResult: summary as unknown as JSONObject,
        nextPullAt: DeviceManagementReadRunner.nextPullAt({
          now,
          intervalInMinutes: interval,
          outcome: "failed",
          failureKind: failure.kind,
        }),
      });

      return { status: "failed", summary, error: failure.message };
    }
  }

  /*
   * Writes the connection's own reading of this read (#10006): 0 for a read
   * that worked, and for one that failed the minutes since its last read
   * that worked - or since it was saved - with what failed. Guarded: false
   * when it could not be written, which the read keeps as a warning.
   */
  private static async recordConnectionReading(data: {
    dependencies: DeviceManagementReadDependencies;
    connection: DeviceManagementConnection;
    interval: number;
    outcome: DeviceManagementConnectionReadOutcome;
    failureKind?: LlmConnectionFailureKind | undefined;
    lastError?: string | undefined;
    now: Date;
  }): Promise<boolean> {
    const record: DeviceManagementConnectionReadRecord = {
      projectId: data.connection.projectId!,
      connectionId: data.connection.id!,
      reading: {
        connectionName: data.connection.name,
        provider: data.connection.provider,
        readIntervalInMinutes: data.interval,
        outcome: data.outcome,
        lastSuccessfulReadAt: data.connection.lastSuccessfulPullAt,
        createdAt: data.connection.createdAt,
        failureKind: data.failureKind,
        lastError: data.lastError,
        asOf: data.now,
      },
    };

    try {
      await (
        data.dependencies.recordConnectionReadings ||
        ((
          records: ReadonlyArray<DeviceManagementConnectionReadRecord>,
        ): Promise<number> => {
          return DeviceManagementConnectionReadMetrics.record(records);
        })
      )([record]);

      return true;
    } catch (error) {
      logger.error(
        `Device management connection ${data.connection.id!.toString()}: how its read went could not be recorded for its alert: ${
          error instanceof Error ? error.message : String(error)
        }`,
      );

      return false;
    }
  }

  /*
   * Every device of a connection, removed ones too, read once a read
   * (#12378) - a page at a time along the connection's index - and put in
   * _id order, the order each stage after the plan has always read them in.
   */
  private static async loadDevices(data: {
    projectId: ObjectID;
    connectionId: ObjectID;
  }): Promise<Array<ManagedDevice>> {
    const devices: Array<ManagedDevice> = [];

    await ManagedDeviceService.forEachDeviceOfConnection({
      projectId: data.projectId,
      connectionId: data.connectionId,
      select: FLEET_DEVICE_SELECT,
      pageSize: DEVICE_PAGE_SIZE,
      onPage: (page: Array<ManagedDevice>): void => {
        devices.push(...page);
      },
    });

    return DeviceManagementReadRunner.inIdOrder(devices);
  }

  // Devices in _id order, as Postgres orders the IDs: as their text compares.
  private static inIdOrder(
    devices: Array<ManagedDevice>,
  ): Array<ManagedDevice> {
    return devices.sort((left: ManagedDevice, right: ManagedDevice): number => {
      const leftId: string = String(left._id);
      const rightId: string = String(right._id);

      return leftId < rightId ? -1 : leftId > rightId ? 1 : 0;
    });
  }

  /*
   * Whether a connection is still there: one deleted while it is read has
   * let its devices' hosts go, and its devices go with it.
   */
  private static async isConnectionThere(
    connectionId: ObjectID,
  ): Promise<boolean> {
    const connection: DeviceManagementConnection | null =
      await DeviceManagementConnectionService.findOneById({
        id: connectionId,
        select: { _id: true },
        props: { isRoot: true },
      });

    return Boolean(connection);
  }

  /*
   * Writes a device plan: creates, updates, removals and purges. The new
   * devices go in as multi-row INSERTs (createMany, 500 a statement), and
   * the changed ones in one UPDATE per DEVICE_WRITE_BATCH_SIZE devices,
   * each given only what changed on it (#12359): a fleet whose every
   * device checked in since the last read is ceil(n / 500) statements, not
   * a read of each row and its UPDATE, one device after another.
   *
   * Answers the connection's devices as written (getDevicesAsWritten), for
   * the stages after it, which read them instead of the database (#12378).
   */
  private static async applyDevicePlan(data: {
    projectId: ObjectID;
    connectionId: ObjectID;
    plan: ManagedDeviceSyncPlan;
    stored: Array<ManagedDevice>;
    now: Date;
  }): Promise<Array<ManagedDevice>> {
    let created: Array<ManagedDevice> = [];

    if (data.plan.creates.length > 0) {
      created = await ManagedDeviceService.createMany({
        items: data.plan.creates.map(
          (create: ManagedDeviceCreate): ManagedDevice => {
            return DeviceManagementReadRunner.toNewDevice({
              projectId: data.projectId,
              connectionId: data.connectionId,
              create,
            });
          },
        ),
        props: { isRoot: true },
      });
    }

    if (data.plan.updates.length > 0) {
      await ManagedDeviceService.updateColumnsOfDevicesWithoutHooks({
        projectId: data.projectId,
        connectionId: data.connectionId,
        writes: data.plan.updates.map(
          (update: ManagedDeviceUpdate): ManagedDeviceColumnsWrite => {
            return {
              id: update.id,
              columns: DeviceManagementReadRunner.toColumns(update.changes),
            };
          },
        ),
      });
    }

    if (data.plan.removals.length > 0) {
      await ManagedDeviceService.updateBy({
        query: {
          projectId: data.projectId,
          connectionId: data.connectionId,
          _id: QueryHelper.any(data.plan.removals),
        },
        data: { removedAt: data.now },
        limit: data.plan.removals.length,
        skip: 0,
        props: { isRoot: true, ignoreHooks: true },
      });
    }

    if (data.plan.purges.length > 0) {
      const purged: Set<string> = new Set<string>(data.plan.purges);

      // Their hosts are let go first: once the rows go, nothing says which.
      await ManagedDeviceInventory.releaseDevices(
        data.stored.filter((device: ManagedDevice): boolean => {
          return purged.has(device._id!.toString());
        }),
      );

      await ManagedDeviceService.hardDeleteBy({
        query: {
          projectId: data.projectId,
          connectionId: data.connectionId,
          _id: QueryHelper.any(data.plan.purges),
        },
        limit: data.plan.purges.length,
        skip: 0,
        props: { isRoot: true },
      });
    }

    return DeviceManagementReadRunner.getDevicesAsWritten({
      stored: data.stored,
      created,
      plan: data.plan,
      now: data.now,
    });
  }

  /*
   * The connection's devices as a plan's writes left them: what a read of
   * them after applyDevicePlan answers, without that read (#12378). The
   * stored ones brought up to date in place - each change as its column
   * stores it (toStoredDeviceColumns), the removed ones marked as the
   * write marks them, the purged ones gone - and the new ones as they were
   * inserted, every column they were not given null. In _id order, the
   * order each stage after the plan has always read them in.
   */
  private static getDevicesAsWritten(data: {
    stored: Array<ManagedDevice>;
    created: Array<ManagedDevice>;
    plan: ManagedDeviceSyncPlan;
    now: Date;
  }): Array<ManagedDevice> {
    const purged: Set<string> = new Set<string>(data.plan.purges);
    const removed: Set<string> = new Set<string>(data.plan.removals);
    const changes: Map<string, Record<string, unknown>> = new Map<
      string,
      Record<string, unknown>
    >();

    for (const update of data.plan.updates) {
      changes.set(update.id, {
        ...(changes.get(update.id) || {}),
        ...ManagedDeviceService.toStoredDeviceColumns(
          DeviceManagementReadRunner.toColumns(update.changes),
        ),
      });
    }

    const devices: Array<ManagedDevice> = [];

    for (const device of data.stored) {
      const id: string = device._id!.toString();

      if (purged.has(id)) {
        continue;
      }

      Object.assign(device, changes.get(id) || {});

      if (removed.has(id)) {
        device.removedAt = data.now;
      }

      devices.push(device);
    }

    for (const device of data.created) {
      for (const column of Object.keys(FLEET_DEVICE_SELECT)) {
        if (
          (device as unknown as Record<string, unknown>)[column] === undefined
        ) {
          (device as unknown as Record<string, unknown>)[column] = null;
        }
      }

      devices.push(device);
    }

    return DeviceManagementReadRunner.inIdOrder(devices);
  }

  /*
   * A device new to OneUptime, as its row is inserted: its connection, the
   * service's ID for it, what the service says of it and its check-in -
   * each as its column stores it (toStoredDeviceColumns), so the row
   * inserted is the row the read hands on. Each text is cut to its
   * column's width, so one device's long name never fails the devices
   * inserted beside it. Created by OneUptime, as the service's own create
   * stamps a root write (#10290).
   */
  private static toNewDevice(data: {
    projectId: ObjectID;
    connectionId: ObjectID;
    create: ManagedDeviceCreate;
  }): ManagedDevice {
    const device: ManagedDevice = new ManagedDevice();
    device.projectId = data.projectId;
    device.connectionId = data.connectionId;
    device.providerDeviceId = data.create.providerDeviceId;

    const columns: Record<string, unknown> =
      ManagedDeviceService.toStoredDeviceColumns({
        ...DeviceManagementReadRunner.toColumns(
          data.create.fields as unknown as Record<string, unknown>,
        ),
        ...(data.create.lastCheckInAt
          ? { lastCheckInAt: data.create.lastCheckInAt }
          : {}),
      });

    for (const [key, value] of Object.entries(columns)) {
      if (value !== null) {
        (device as unknown as Record<string, unknown>)[key] = value;
      }
    }

    // As the column's default has it, so the device handed on says so too.
    device.isInventoryItemArchivedOnRemoval = false;
    device.createdByActorType = RecordActorType.System;

    ManagedDeviceService.truncateStringColumnsToMaxLength(
      device as unknown as Record<string, unknown>,
    );

    return device;
  }

  // A device's columns, as the model takes them (empty text as null).
  private static toColumns(changes: Record<string, unknown>): JSONObject {
    const columns: JSONObject = {};

    for (const [key, value] of Object.entries(changes)) {
      columns[key] = (value === "" ? null : value) as JSONObject[string];
    }

    return columns;
  }

  /*
   * The installed apps of the devices that are due, while the budget
   * lasts, and at most as many devices as the read reads apps of
   * (MAX_APP_DEVICES_PER_READ, or the service's own, lower cap). A device
   * whose apps cannot be read is tried again next read; a refused key, a
   * permission the key lacks or a rate limit ends the apps for this read.
   */
  private static async readApps(data: {
    projectId: ObjectID;
    connectionId: ObjectID;
    session: DeviceManagementSession;
    enterpriseId: string;
    // The connection's devices as the read wrote them (#12378).
    devices: ReadonlyArray<ManagedDevice>;
    now: Date;
  }): Promise<AppsReadOutcome> {
    // The devices the service still lists.
    const devices: Array<ManagedDevice> = data.devices.filter(
      (device: ManagedDevice): boolean => {
        return !device.removedAt;
      },
    );

    const due: Array<{
      id: string;
      providerDeviceId: string;
      appsReadAt: Date | null;
      isRemoved: boolean;
    }> = getAppsDueDevices(
      devices
        // A device whose apps its service does not list is never due.
        .filter((device: ManagedDevice): boolean => {
          const platform: ManagedDevicePlatform = readManagedDevicePlatform(
            device.platform,
          );

          return data.session.readsAppsOf({ platform });
        })
        .map(
          (
            device: ManagedDevice,
          ): {
            id: string;
            providerDeviceId: string;
            appsReadAt: Date | null;
            isRemoved: boolean;
          } => {
            return {
              id: device._id!.toString(),
              providerDeviceId: device.providerDeviceId || "",
              appsReadAt: device.appsReadAt
                ? new Date(device.appsReadAt)
                : null,
              isRemoved: false,
            };
          },
        ),
      data.now,
    );

    const serviceCap: number | undefined = data.session.maxAppDevicesPerRead;
    const limit: number = Math.min(
      MAX_APP_DEVICES_PER_READ,
      serviceCap !== undefined && serviceCap >= 0
        ? serviceCap
        : MAX_APP_DEVICES_PER_READ,
    );
    let read: number = 0;
    let attempted: number = 0;
    let failed: boolean = false;
    let mayCarryOn: boolean = true;

    for (const device of due) {
      if (attempted >= limit) {
        // The service's own cap waits for the next scheduled read.
        mayCarryOn = serviceCap === undefined;
        break;
      }

      if (!data.session.hasBudgetFor(2)) {
        break;
      }

      attempted++;

      let apps: Array<ProviderApp>;

      try {
        apps = await data.session.readApps({
          enterpriseId: data.enterpriseId,
          providerDeviceId: device.providerDeviceId,
        });
      } catch (error) {
        if (error instanceof DeviceManagementBudgetSpent) {
          break;
        }

        failed = true;

        if (
          error instanceof LlmProviderError &&
          (error.kind === LlmConnectionFailureKind.Authentication ||
            error.kind === LlmConnectionFailureKind.Permission ||
            error.kind === LlmConnectionFailureKind.RateLimited)
        ) {
          // A rate limit is carried on after its wait; a refusal is the next scheduled read's.
          mayCarryOn = error.kind === LlmConnectionFailureKind.RateLimited;
          break;
        }

        logger.debug(
          `Managed device ${device.id}: its apps could not be read: ${
            error instanceof Error ? error.message : String(error)
          }`,
        );
        continue;
      }

      try {
        await DeviceManagementReadRunner.writeApps({
          projectId: data.projectId,
          connectionId: data.connectionId,
          deviceId: new ObjectID(device.id),
          apps,
          now: data.now,
        });
        read++;
      } catch (error) {
        failed = true;
        logger.error(
          `Managed device ${device.id}: its apps could not be recorded: ${
            error instanceof Error ? error.message : String(error)
          }`,
        );
      }
    }

    return {
      read,
      waiting: Math.max(0, due.length - read),
      failed,
      mayCarryOn,
    };
  }

  /*
   * The battery of each listed device whose service says one only when
   * asked about the device alone (#10287), set on the fleet's devices
   * before they are written:
   *
   *   - every such device keeps what it was last asked - its level, and
   *     the check-in it was asked at (BATTERY_READ_AT_CHECK_IN_DETAIL) -
   *     as its service's device list says none;
   *   - the ones that checked in since are asked again
   *     (getBatteryLookups), one request each, while the read's budget
   *     lasts.
   *
   * A device not asked when it was due keeps its marker, so the next read
   * asks it. A device its service no longer knows (404) is skipped; any
   * other refusal - a key refused, a permission missing, Graph asking to
   * slow down past what its client waits, a request it no longer takes -
   * ends the batteries for this read. False then, which the read keeps as
   * a warning, never its failure.
   */
  private static async readBatteries(data: {
    session: DeviceManagementSession;
    fleet: DeviceManagementFleetRead;
    storedDevices: Array<StoredManagedDevice>;
    checkIns: ReadonlyMap<string, Date>;
  }): Promise<boolean> {
    const readsBatteryOf: (device: {
      platform: ManagedDevicePlatform;
    }) => boolean = data.session.readsBatteryOf!.bind(data.session);
    const storedById: Map<string, StoredManagedDevice> = new Map<
      string,
      StoredManagedDevice
    >();
    const askedAtCheckIns: Map<string, string> = new Map<string, string>();

    for (const device of data.storedDevices) {
      storedById.set(device.providerDeviceId, device);

      const askedAt: unknown =
        device.fields.details?.[BATTERY_READ_AT_CHECK_IN_DETAIL];

      if (typeof askedAt === "string" && askedAt) {
        askedAtCheckIns.set(device.providerDeviceId, askedAt);
      }
    }

    const listedById: Map<string, ProviderDevice> = new Map<
      string,
      ProviderDevice
    >();

    for (const device of data.fleet.devices) {
      if (!readsBatteryOf({ platform: device.platform })) {
        continue;
      }

      listedById.set(device.providerDeviceId, device);

      // What it was last asked, kept: its service's list says no battery.
      const stored: StoredManagedDevice | undefined = storedById.get(
        device.providerDeviceId,
      );
      device.batteryLevel = stored?.fields.batteryLevel ?? null;

      const askedAt: string | undefined = askedAtCheckIns.get(
        device.providerDeviceId,
      );

      if (askedAt) {
        device.details = {
          ...device.details,
          [BATTERY_READ_AT_CHECK_IN_DETAIL]: askedAt,
        };
      }
    }

    for (const id of getBatteryLookups({
      devices: data.fleet.devices,
      readsBatteryOf,
      askedAtCheckIns,
      checkIns: data.checkIns,
    })) {
      if (!data.session.hasBudgetFor(1)) {
        return true;
      }

      const device: ProviderDevice = listedById.get(id)!;
      const checkIn: Date = data.checkIns.get(id)!;

      try {
        device.batteryLevel = await data.session.readBatteryLevel!(id);
        device.details = {
          ...device.details,
          [BATTERY_READ_AT_CHECK_IN_DETAIL]: checkIn.toISOString(),
        };
      } catch (error) {
        if (error instanceof DeviceManagementBudgetSpent) {
          return true;
        }

        // A device its service no longer knows: the list drops it next.
        if (error instanceof LlmProviderError && error.statusCode === 404) {
          continue;
        }

        logger.debug(
          `Managed device ${id}: its battery could not be read, and no other is asked this read: ${
            error instanceof Error ? error.message : String(error)
          }`,
        );

        return false;
      }
    }

    return true;
  }

  // One device's apps: what changed written, and when they were read.
  private static async writeApps(data: {
    projectId: ObjectID;
    connectionId: ObjectID;
    deviceId: ObjectID;
    apps: Array<ProviderApp>;
    now: Date;
  }): Promise<void> {
    const stored: Array<ManagedDeviceApp> =
      await ManagedDeviceAppService.findBy({
        query: { managedDeviceId: data.deviceId },
        select: {
          _id: true,
          packageName: true,
          appName: true,
          versionName: true,
          versionCode: true,
          state: true,
          isKioskApp: true,
          isManagedByService: true,
        },
        skip: 0,
        limit: 10000,
        props: { isRoot: true },
      });

    const plan: ManagedDeviceAppSyncPlan = planManagedDeviceAppSync({
      stored: stored.map(toStoredManagedDeviceApp),
      apps: data.apps,
    });

    for (const app of plan.creates) {
      const row: ManagedDeviceApp = new ManagedDeviceApp();
      row.projectId = data.projectId;
      row.connectionId = data.connectionId;
      row.managedDeviceId = data.deviceId;
      DeviceManagementReadRunner.assignApp(row, app);

      await ManagedDeviceAppService.create({
        data: row,
        props: { isRoot: true },
      });
    }

    for (const update of plan.updates) {
      await ManagedDeviceAppService.updateOneById({
        id: new ObjectID(update.id),
        data: {
          appName: update.app.appName || null,
          versionName: update.app.versionName || null,
          versionCode: update.app.versionCode || null,
          state: update.app.state || null,
          isKioskApp: update.app.isKioskApp,
          isManagedByService: update.app.isManagedByService,
        } as never,
        props: { isRoot: true, ignoreHooks: true },
      });
    }

    if (plan.deletes.length > 0) {
      await ManagedDeviceAppService.hardDeleteBy({
        query: {
          managedDeviceId: data.deviceId,
          _id: QueryHelper.any(plan.deletes),
        },
        limit: plan.deletes.length,
        skip: 0,
        props: { isRoot: true },
      });
    }

    await ManagedDeviceService.updateOneById({
      id: data.deviceId,
      data: { appsReadAt: data.now, appCount: data.apps.length },
      props: { isRoot: true, ignoreHooks: true },
    });
  }

  private static assignApp(row: ManagedDeviceApp, app: ProviderApp): void {
    row.packageName = app.packageName;

    if (app.appName) {
      row.appName = app.appName;
    }

    if (app.versionName) {
      row.versionName = app.versionName;
    }

    if (app.versionCode) {
      row.versionCode = app.versionCode;
    }

    if (app.state) {
      row.state = app.state;
    }

    row.isKioskApp = app.isKioskApp;
    row.isManagedByService = app.isManagedByService;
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
      await DeviceManagementConnectionService.updateOneById({
        id: connectionId,
        // JSON columns make the typed partial too deep for TypeScript.
        data: data as never,
        props: { isRoot: true, ignoreHooks: true },
      });
    } catch (error) {
      logger.error(
        `Device management connection ${connectionId.toString()}: the read's outcome could not be recorded: ${
          error instanceof Error ? error.message : String(error)
        }`,
      );
    }
  }
}
