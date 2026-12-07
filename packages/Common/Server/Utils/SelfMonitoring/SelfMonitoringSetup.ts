import { IsBillingEnabled } from "../../EnvironmentConfig";
import Semaphore, {
  SemaphoreLockTimeoutError,
  SemaphoreMutex,
} from "../../Infrastructure/Semaphore";
import AlertSeverityService from "../../Services/AlertSeverityService";
import DashboardService from "../../Services/DashboardService";
import GlobalConfigService from "../../Services/GlobalConfigService";
import IncidentSeverityService from "../../Services/IncidentSeverityService";
import InstanceHealthLogService from "../../Services/InstanceHealthLogService";
import MonitorService from "../../Services/MonitorService";
import MonitorStatusService from "../../Services/MonitorStatusService";
import ProjectService from "../../Services/ProjectService";
import TelemetryIngestionKeyService from "../../Services/TelemetryIngestionKeyService";
import logger, { OPERATOR_NOTICE } from "../Logger";
import SelfMonitoringSettingsReader, {
  isSelfMonitoringKeyUsable,
} from "./SelfMonitoringSettingsReader";
import AlertSeverity from "../../../Models/DatabaseModels/AlertSeverity";
import Dashboard from "../../../Models/DatabaseModels/Dashboard";
import IncidentSeverity from "../../../Models/DatabaseModels/IncidentSeverity";
import InstanceHealthLog, {
  InstanceHealthLogEventType,
  InstanceHealthLogStatus,
} from "../../../Models/DatabaseModels/InstanceHealthLog";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import MonitorStatus from "../../../Models/DatabaseModels/MonitorStatus";
import Project from "../../../Models/DatabaseModels/Project";
import TelemetryIngestionKey from "../../../Models/DatabaseModels/TelemetryIngestionKey";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import {
  DASHBOARD_TEMPLATE_MISC_DATA_KEY,
  DashboardTemplateType,
} from "../../../Types/Dashboard/DashboardTemplates";
import { LIMIT_PER_PROJECT } from "../../../Types/Database/LimitMax";
import { getNumbersTakenNameData } from "../../../Types/Database/RequiredUniqueNames";
import BadDataException from "../../../Types/Exception/BadDataException";
import {
  SELF_MONITORING_AUDIT_WORDS,
  InstanceHealthLogWords,
  getInstanceHealthLogColumns,
  getInstanceHealthLogEnglish,
} from "../../../Types/InstallationHealth/InstanceHealthLogWords";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import {
  AlertImportItem,
  AlertImportPlan,
  ImportedAlertRule,
} from "../../../Types/ObservabilityImport/ObservabilityImport";
import {
  SELF_MONITORING_DASHBOARD_NAME,
  SELF_MONITORING_INGESTION_KEY_NAME,
  SELF_MONITORING_PROJECT_NAME,
  SelfMonitoringSettings,
  toSelfMonitoringSettingsJSON,
} from "../../../Types/SelfMonitoring/SelfMonitoring";
import { getSelfMonitoringAlertRulesDocument } from "../../../Types/SelfMonitoring/SelfMonitoringAlertRules";
import TelemetryIngestionKeyType from "../../../Types/Telemetry/TelemetryIngestionKeyType";
import {
  AlertImportAction,
  AlertImportSeeds,
  buildImportedMonitorSteps,
  getImportedMonitorType,
} from "../../../Utils/ObservabilityImport/AlertImportMonitorBuilder";
import { convertPrometheusRules } from "../../../Utils/ObservabilityImport/Prometheus/PrometheusRules";

/*
 * TURNING ON AND OFF ADMIN DASHBOARD > SETTINGS > MONITOR THIS ONEUPTIME
 * (#12833).
 *
 * On makes what OneUptime's own telemetry needs, or finds again what it made
 * before: a project (SELF_MONITORING_PROJECT_NAME), whose owner is the
 * master admin who turned it on; a Server ingestion key in it; a dashboard
 * made from the OneUptime template; and a monitor for each alert to start
 * from (SelfMonitoringAlertRules), each opening an alert. Each is written
 * to the server's settings as soon as it is made, so a setup that stops half
 * way is taken up where it stopped, and nothing is made twice.
 *
 * Only what it made is used again, found by the ids it keeps: never a
 * project found by its name, which anyone may give theirs, and which would
 * then be sent OneUptime's own logs. A dashboard or monitor a master admin
 * deleted stays deleted; a project that is gone is made again, with all of
 * it. Off keeps everything, so on again uses the same project.
 *
 * Every process takes it up within a minute (SelfMonitoringWatcher, and the
 * global probes' /alive). Not on OneUptime Cloud, which its own team watches.
 */

export const SELF_MONITORING_ON_CLOUD_MESSAGE: string =
  "Monitor This OneUptime is for a self-hosted OneUptime: OneUptime Cloud is watched by its own team.";

export const SELF_MONITORING_BUSY_MESSAGE: string =
  "Monitor This OneUptime is being turned on or off by another master admin right now. Try again in a minute.";

const LOCK_NAMESPACE: string = "self-monitoring";
const LOCK_KEY: string = "setup";

// Making a project and its monitors takes seconds; a lock never given back runs out.
const LOCK_TIMEOUT_IN_MS: number = 2 * 60 * 1000;
const LOCK_WAIT_IN_MS: number = 5 * 1000;

// What the alerts to start from become: one monitor each.
export interface SelfMonitoringMonitorPlan {
  name: string;
  rule: ImportedAlertRule;
}

export const planSelfMonitoringMonitors: () => Array<SelfMonitoringMonitorPlan> =
  (): Array<SelfMonitoringMonitorPlan> => {
    const plan: AlertImportPlan = convertPrometheusRules([
      getSelfMonitoringAlertRulesDocument(),
    ]);

    return plan.items
      .filter((item: AlertImportItem): boolean => {
        return Boolean(item.rule && item.name);
      })
      .map((item: AlertImportItem): SelfMonitoringMonitorPlan => {
        return { name: item.name, rule: item.rule as ImportedAlertRule };
      });
  };

const describeError: (error: unknown) => string = (error: unknown): string => {
  return error instanceof Error ? error.message : String(error);
};

export default class SelfMonitoringSetup {
  public static async turnOn(data: {
    userId: ObjectID;
  }): Promise<SelfMonitoringSettings> {
    if (IsBillingEnabled) {
      throw new BadDataException(SELF_MONITORING_ON_CLOUD_MESSAGE);
    }

    return await this.whileHeld(async (): Promise<SelfMonitoringSettings> => {
      let settings: SelfMonitoringSettings =
        await SelfMonitoringSettingsReader.readSettings();

      const existingProject: Project | null = settings.projectId
        ? await ProjectService.findOneById({
            id: new ObjectID(settings.projectId),
            select: { _id: true },
            props: { isRoot: true },
          })
        : null;

      const isNewProject: boolean = !existingProject?.id;
      let projectId: ObjectID;

      if (existingProject?.id) {
        projectId = existingProject.id;
      } else {
        projectId = await this.createProject(data.userId);
        settings = {
          ...settings,
          projectId: projectId.toString(),
          telemetryIngestionKeyId: null,
          dashboardId: null,
          monitorIds: [],
        };
        await this.write(settings);
      }

      const key: TelemetryIngestionKey | null =
        await SelfMonitoringSettingsReader.readKey(settings);

      if (!isSelfMonitoringKeyUsable(key)) {
        const keyId: ObjectID = await this.createIngestionKey({
          projectId,
          userId: data.userId,
        });
        settings = { ...settings, telemetryIngestionKeyId: keyId.toString() };
        await this.write(settings);
      }

      if (isNewProject || !settings.dashboardId) {
        const dashboardId: ObjectID | null = await this.createDashboard({
          projectId,
          userId: data.userId,
        });

        if (dashboardId) {
          settings = { ...settings, dashboardId: dashboardId.toString() };
          await this.write(settings);
        }
      }

      if (isNewProject || settings.monitorIds.length === 0) {
        const monitorIds: Array<string> = await this.createMonitors({
          projectId,
          userId: data.userId,
        });

        if (monitorIds.length > 0) {
          settings = { ...settings, monitorIds };
          await this.write(settings);
        }
      }

      settings = {
        ...settings,
        enabled: true,
        changedAt: new Date().toISOString(),
        changedByUserId: data.userId.toString(),
      };
      await this.write(settings);

      await this.record({
        eventType: InstanceHealthLogEventType.SelfMonitoringTurnedOn,
        words: {
          template: SELF_MONITORING_AUDIT_WORDS.turnedOn,
          values: {
            userId: data.userId.toString(),
            projectId: projectId.toString(),
          },
        },
        settings,
      });

      return settings;
    });
  }

  public static async turnOff(data: {
    userId: ObjectID;
  }): Promise<SelfMonitoringSettings> {
    return await this.whileHeld(async (): Promise<SelfMonitoringSettings> => {
      const settings: SelfMonitoringSettings = {
        ...(await SelfMonitoringSettingsReader.readSettings()),
        enabled: false,
        changedAt: new Date().toISOString(),
        changedByUserId: data.userId.toString(),
      };

      await this.write(settings);

      await this.record({
        eventType: InstanceHealthLogEventType.SelfMonitoringTurnedOff,
        words: {
          template: SELF_MONITORING_AUDIT_WORDS.turnedOff,
          values: { userId: data.userId.toString() },
        },
        settings,
      });

      return settings;
    });
  }

  // One change at a time across every App process, so nothing is made twice.
  private static async whileHeld(
    change: () => Promise<SelfMonitoringSettings>,
  ): Promise<SelfMonitoringSettings> {
    let mutex: SemaphoreMutex | null = null;

    try {
      mutex = await Semaphore.lock({
        key: LOCK_KEY,
        namespace: LOCK_NAMESPACE,
        lockTimeout: LOCK_TIMEOUT_IN_MS,
        acquireTimeout: LOCK_WAIT_IN_MS,
        // Never thrown from the refresh timer, where nothing could catch it.
        onLockLost: (err: Error): void => {
          logger.warn(
            "Monitor This OneUptime: the lock on its setup was lost while it was set up.",
          );
          logger.warn(err);
        },
      });
    } catch (err) {
      if (err instanceof SemaphoreLockTimeoutError) {
        throw new BadDataException(SELF_MONITORING_BUSY_MESSAGE);
      }

      // Valkey unreachable: set up without the lock rather than not at all.
      logger.warn(
        `Monitor This OneUptime: could not take the lock on its setup (${describeError(err)}), so it is set up without it.`,
      );
    }

    try {
      return await change();
    } finally {
      if (mutex) {
        try {
          await Semaphore.release(mutex);
        } catch (err) {
          // A lock not given back runs out.
          logger.debug(err);
        }
      }
    }
  }

  private static async write(settings: SelfMonitoringSettings): Promise<void> {
    await GlobalConfigService.writeSelfMonitoring(
      toSelfMonitoringSettingsJSON(settings),
    );
  }

  /*
   * Said in the server's log whatever LOG_LEVEL is, and in OneUptime Health
   * > Instance Logs, as a master admin's other changes to the install are.
   * The change holds whether or not the entry can be written.
   */
  private static async record(data: {
    eventType: InstanceHealthLogEventType;
    // In English for the server's log; in the reader's on Instance Logs (#12803).
    words: InstanceHealthLogWords;
    settings: SelfMonitoringSettings;
  }): Promise<void> {
    const message: string = getInstanceHealthLogEnglish(data.words);

    logger.info(message, OPERATOR_NOTICE);

    try {
      const columns: { messageTemplate: string; messageValues: JSONObject } =
        getInstanceHealthLogColumns(data.words);
      const log: InstanceHealthLog = new InstanceHealthLog();
      log.eventType = data.eventType;
      log.status = InstanceHealthLogStatus.Succeeded;
      log.message = message;
      log.messageTemplate = columns.messageTemplate;
      log.messageValues = columns.messageValues;
      log.metadata = toSelfMonitoringSettingsJSON(data.settings);
      log.completedAt = new Date();

      await InstanceHealthLogService.create({
        data: log,
        props: { isRoot: true },
      });
    } catch (err) {
      logger.error(
        "Could not record in OneUptime Health > Instance Logs that Monitor This OneUptime was turned on or off: the server's log above says so.",
      );
      logger.error(err);
    }
  }

  private static async createProject(userId: ObjectID): Promise<ObjectID> {
    const project: Project = new Project();
    project.name = SELF_MONITORING_PROJECT_NAME;

    const created: Project = await ProjectService.create({
      data: project,
      props: { isRoot: true, userId: userId },
    });

    return created.id!;
  }

  private static async createIngestionKey(data: {
    projectId: ObjectID;
    userId: ObjectID;
  }): Promise<ObjectID> {
    const key: TelemetryIngestionKey = new TelemetryIngestionKey();
    key.projectId = data.projectId;
    key.name = SELF_MONITORING_INGESTION_KEY_NAME;
    key.description =
      "The key OneUptime's own services send their metrics, traces and logs with (Admin Dashboard > Settings > Monitor This OneUptime). Turn that off before you delete it.";
    key.keyType = TelemetryIngestionKeyType.Server;

    const created: TelemetryIngestionKey =
      await TelemetryIngestionKeyService.create({
        data: key,
        miscDataProps: getNumbersTakenNameData(),
        props: {
          isRoot: true,
          tenantId: data.projectId,
          userId: data.userId,
        },
      });

    return created.id!;
  }

  /*
   * The dashboard, from the OneUptime template: null when it could not be
   * made, which leaves the rest of the setup as it is. A dashboard of that
   * name in the project is used, as names are unique in a project.
   */
  private static async createDashboard(data: {
    projectId: ObjectID;
    userId: ObjectID;
  }): Promise<ObjectID | null> {
    try {
      const existing: Dashboard | null = await DashboardService.findOneBy({
        query: {
          projectId: data.projectId,
          name: SELF_MONITORING_DASHBOARD_NAME,
        },
        select: { _id: true },
        props: { isRoot: true },
      });

      if (existing?.id) {
        return existing.id;
      }

      const dashboard: Dashboard = new Dashboard();
      dashboard.projectId = data.projectId;
      dashboard.name = SELF_MONITORING_DASHBOARD_NAME;
      dashboard.description =
        "OneUptime's own requests, queues, databases, telemetry ingestion and processes, as it sends them to this project.";

      const created: Dashboard = await DashboardService.create({
        data: dashboard,
        miscDataProps: {
          [DASHBOARD_TEMPLATE_MISC_DATA_KEY]: DashboardTemplateType.OneUptime,
        },
        props: {
          isRoot: true,
          tenantId: data.projectId,
          userId: data.userId,
        },
      });

      return created.id || null;
    } catch (err) {
      logger.warn(
        `Monitor This OneUptime: could not make its dashboard (${describeError(err)}). Make one from the OneUptime template in project ${data.projectId.toString()}.`,
      );
      return null;
    }
  }

  // The monitors made: one for each alert to start from that could be made.
  private static async createMonitors(data: {
    projectId: ObjectID;
    userId: ObjectID;
  }): Promise<Array<string>> {
    let seeds: AlertImportSeeds;

    try {
      seeds = await this.readSeeds(data.projectId);
    } catch (err) {
      logger.warn(
        `Monitor This OneUptime: made no monitors (${describeError(err)}).`,
      );
      return [];
    }

    const made: Array<string> = [];

    for (const plan of planSelfMonitoringMonitors()) {
      try {
        const monitor: Monitor = new Monitor();
        monitor.projectId = data.projectId;
        monitor.name = plan.name;
        monitor.monitorType = getImportedMonitorType(plan.rule);

        if (plan.rule.monitorDescription) {
          monitor.description = plan.rule.monitorDescription;
        }

        monitor.monitorSteps = buildImportedMonitorSteps({
          rule: plan.rule,
          monitorName: plan.name,
          seeds,
          action: AlertImportAction.Alert,
        });

        const created: Monitor = await MonitorService.create({
          data: monitor,
          // A name OneUptime picked: numbered, not refused, if it is taken.
          miscDataProps: getNumbersTakenNameData(),
          props: {
            isRoot: true,
            tenantId: data.projectId,
            userId: data.userId,
          },
        });

        if (created.id) {
          made.push(created.id.toString());
        }
      } catch (err) {
        logger.warn(
          `Monitor This OneUptime: could not make the monitor ${plan.name} (${describeError(err)}).`,
        );
      }
    }

    return made;
  }

  /*
   * The project's statuses and severities, as Monitors > Import reads them:
   * the live ones, statuses by priority and severities by rank.
   */
  private static async readSeeds(
    projectId: ObjectID,
  ): Promise<AlertImportSeeds> {
    const [statuses, incidentSeverities, alertSeverities]: [
      Array<MonitorStatus>,
      Array<IncidentSeverity>,
      Array<AlertSeverity>,
    ] = await Promise.all([
      MonitorStatusService.findBy({
        query: { projectId },
        select: {
          _id: true,
          isOperationalState: true,
          isOfflineState: true,
          isArchived: true,
        },
        sort: { priority: SortOrder.Ascending },
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: { isRoot: true },
      }),
      IncidentSeverityService.findBy({
        query: { projectId },
        select: { _id: true, isArchived: true },
        sort: { order: SortOrder.Ascending },
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: { isRoot: true },
      }),
      AlertSeverityService.findBy({
        query: { projectId },
        select: { _id: true, isArchived: true },
        sort: { order: SortOrder.Ascending },
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: { isRoot: true },
      }),
    ]);

    const live: <T extends { isArchived?: boolean | undefined }>(
      values: Array<T>,
    ) => Array<T> = <T extends { isArchived?: boolean | undefined }>(
      values: Array<T>,
    ): Array<T> => {
      return values.filter((value: T): boolean => {
        return value.isArchived !== true;
      });
    };

    const liveStatuses: Array<MonitorStatus> = live(statuses);
    const operational: ObjectID | undefined =
      liveStatuses.find((status: MonitorStatus): boolean => {
        return Boolean(status.isOperationalState);
      })?.id || undefined;
    const offline: ObjectID | undefined =
      liveStatuses.find((status: MonitorStatus): boolean => {
        return Boolean(status.isOfflineState);
      })?.id || undefined;

    if (!operational || !offline) {
      throw new BadDataException(
        "The project has no monitor status marked as operational, or none marked as offline, so its monitors have no status to start in or to go to. Add them under Monitors > Settings > Monitor Status, then turn Monitor This OneUptime off and on again.",
      );
    }

    const idsOf: <T extends { id: ObjectID | null }>(
      values: Array<T>,
    ) => Array<ObjectID> = <T extends { id: ObjectID | null }>(
      values: Array<T>,
    ): Array<ObjectID> => {
      return values
        .map((value: T): ObjectID | null => {
          return value.id;
        })
        .filter((id: ObjectID | null): id is ObjectID => {
          return Boolean(id);
        });
    };

    return {
      operationalStatusId: operational,
      degradedStatusId:
        liveStatuses.find((status: MonitorStatus): boolean => {
          return !status.isOperationalState && !status.isOfflineState;
        })?.id || undefined,
      offlineStatusId: offline,
      rankedIncidentSeverityIds: idsOf(live(incidentSeverities)),
      rankedAlertSeverityIds: idsOf(live(alertSeverities)),
    };
  }
}
