import {
  DisableTelemetryIngestion,
  IsBillingEnabled,
} from "../../EnvironmentConfig";
import DashboardService from "../../Services/DashboardService";
import MonitorService from "../../Services/MonitorService";
import ProjectService from "../../Services/ProjectService";
import ServiceService from "../../Services/ServiceService";
import UserService from "../../Services/UserService";
import QueryHelper from "../../Types/Database/QueryHelper";
import SelfHeartbeat from "../InstanceHealth/SelfHeartbeat";
import logger from "../Logger";
import Telemetry from "../Telemetry";
import SelfMonitoringSettingsReader, {
  isSelfMonitoringKeyUsable,
} from "./SelfMonitoringSettingsReader";
import Dashboard from "../../../Models/DatabaseModels/Dashboard";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import Project from "../../../Models/DatabaseModels/Project";
import Service from "../../../Models/DatabaseModels/Service";
import TelemetryIngestionKey from "../../../Models/DatabaseModels/TelemetryIngestionKey";
import User from "../../../Models/DatabaseModels/User";
import { InstallationHealthSelfHeartbeat } from "../../../Types/InstallationHealth/SelfHeartbeatHealth";
import ObjectID from "../../../Types/ObjectID";
import {
  SelfMonitoringOutsideHeartbeat,
  SelfMonitoringRecord,
  SelfMonitoringService,
  SelfMonitoringSettings,
  SelfMonitoringStatus,
} from "../../../Types/SelfMonitoring/SelfMonitoring";

/*
 * WHAT ADMIN DASHBOARD > SETTINGS > MONITOR THIS ONEUPTIME SHOWS (#12833):
 * whether it is on, who changed it last, what it made - while each is
 * still there - which of OneUptime's services have sent to the project and
 * when, and the heartbeat to someone outside it, which it recommends.
 */

// The most services listed: a OneUptime has a few kinds, each with a few replicas.
const MAX_SERVICES: number = 50;

const recordOf: (data: {
  id: ObjectID | null | undefined;
  name: string | null | undefined;
}) => SelfMonitoringRecord | null = (data: {
  id: ObjectID | null | undefined;
  name: string | null | undefined;
}): SelfMonitoringRecord | null => {
  if (!data.id) {
    return null;
  }

  return { id: data.id.toString(), name: data.name || data.id.toString() };
};

export default class SelfMonitoringStatusReader {
  public static async read(): Promise<SelfMonitoringStatus> {
    const settings: SelfMonitoringSettings =
      await SelfMonitoringSettingsReader.readSettings();
    const projectId: ObjectID | null = settings.projectId
      ? new ObjectID(settings.projectId)
      : null;

    const [project, dashboard, monitors, key, services, changedBy, heartbeat]: [
      Project | null,
      Dashboard | null,
      Array<Monitor>,
      TelemetryIngestionKey | null,
      Array<Service>,
      string | null,
      SelfMonitoringOutsideHeartbeat,
    ] = await Promise.all([
      projectId
        ? ProjectService.findOneById({
            id: projectId,
            select: { _id: true, name: true },
            props: { isRoot: true },
          })
        : Promise.resolve(null),
      projectId && settings.dashboardId
        ? DashboardService.findOneBy({
            query: { _id: settings.dashboardId, projectId },
            select: { _id: true, name: true },
            props: { isRoot: true },
          })
        : Promise.resolve(null),
      projectId && settings.monitorIds.length > 0
        ? MonitorService.findBy({
            query: {
              projectId,
              _id: QueryHelper.anyOfIds(settings.monitorIds),
            },
            select: { _id: true, name: true },
            skip: 0,
            limit: settings.monitorIds.length,
            props: { isRoot: true },
          })
        : Promise.resolve([]),
      SelfMonitoringSettingsReader.readKey(settings),
      projectId ? this.readServices(projectId) : Promise.resolve([]),
      this.readUser(settings.changedByUserId),
      this.readHeartbeat(),
    ]);

    return {
      isAvailable: !IsBillingEnabled,
      enabled: settings.enabled,
      changedAt: settings.changedAt,
      changedBy,
      project: recordOf({ id: project?.id, name: project?.name }),
      dashboard: recordOf({ id: dashboard?.id, name: dashboard?.name }),
      monitors: monitors
        .map((monitor: Monitor): SelfMonitoringRecord | null => {
          return recordOf({ id: monitor.id, name: monitor.name });
        })
        .filter((record: SelfMonitoringRecord | null): boolean => {
          return record !== null;
        }) as Array<SelfMonitoringRecord>,
      ingestionKey: recordOf({ id: key?.id, name: key?.name }),
      isIngestionKeyUsable: isSelfMonitoringKeyUsable(key),
      services: services
        .map((service: Service): SelfMonitoringService => {
          return {
            name: service.name || "",
            lastSeenAt: service.lastSeenAt
              ? new Date(service.lastSeenAt).toISOString()
              : null,
          };
        })
        .filter((service: SelfMonitoringService): boolean => {
          return service.name.length > 0;
        }),
      isEnvironmentEndpointSet: Telemetry.hasOtlpEndpointSetting(),
      isTelemetryIngestionDisabled: DisableTelemetryIngestion,
      heartbeat,
    };
  }

  // The project's services, the ones heard from most recently first.
  private static async readServices(
    projectId: ObjectID,
  ): Promise<Array<Service>> {
    const services: Array<Service> = await ServiceService.findBy({
      query: { projectId },
      select: { _id: true, name: true, lastSeenAt: true },
      skip: 0,
      limit: MAX_SERVICES,
      props: { isRoot: true },
    });

    const timeOf: (service: Service) => number = (service: Service): number => {
      return service.lastSeenAt ? new Date(service.lastSeenAt).getTime() : 0;
    };

    return [...services].sort((a: Service, b: Service): number => {
      return timeOf(b) - timeOf(a);
    });
  }

  // Who changed it last: their name, or their email.
  private static async readUser(userId: string | null): Promise<string | null> {
    if (!userId) {
      return null;
    }

    try {
      const user: User | null = await UserService.findOneById({
        id: new ObjectID(userId),
        select: { _id: true, name: true, email: true },
        props: { isRoot: true },
      });

      return user?.name?.toString() || user?.email?.toString() || null;
    } catch (err) {
      logger.debug(err);
      return null;
    }
  }

  /*
   * The heartbeat to someone outside, as OneUptime Health reads it: the
   * host alone, never the URL, which holds a monitor's secret key.
   */
  private static async readHeartbeat(): Promise<SelfMonitoringOutsideHeartbeat> {
    const host: string | null = SelfHeartbeat.getHost();

    if (!host) {
      return { host: null, lastSentAt: null, lastAnswered: null };
    }

    try {
      const heartbeat: InstallationHealthSelfHeartbeat | null =
        await SelfHeartbeat.getSelfHeartbeat();
      const statusCode: number | null | undefined =
        heartbeat?.lastAttempt?.statusCode;

      return {
        host,
        lastSentAt: heartbeat?.lastAttempt?.at || null,
        lastAnswered: heartbeat?.lastAttempt
          ? typeof statusCode === "number" &&
            statusCode >= 200 &&
            statusCode < 300
          : null,
      };
    } catch (err) {
      logger.debug(err);
      return { host, lastSentAt: null, lastAnswered: null };
    }
  }
}
