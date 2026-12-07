let mockIsBillingEnabled: boolean = false;

jest.mock("../../../../Server/EnvironmentConfig", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "../../../../Server/EnvironmentConfig",
  ) as Record<string, unknown>;

  const mocked: Record<string, unknown> = {
    ...actual,
    __esModule: true,
  };

  Object.defineProperty(mocked, "IsBillingEnabled", {
    get: (): boolean => {
      return mockIsBillingEnabled;
    },
  });

  return mocked;
});

import AlertSeverity from "../../../../Models/DatabaseModels/AlertSeverity";
import Dashboard from "../../../../Models/DatabaseModels/Dashboard";
import GlobalConfig from "../../../../Models/DatabaseModels/GlobalConfig";
import IncidentSeverity from "../../../../Models/DatabaseModels/IncidentSeverity";
import InstanceHealthLog, {
  InstanceHealthLogEventType,
  InstanceHealthLogStatus,
} from "../../../../Models/DatabaseModels/InstanceHealthLog";
import Monitor from "../../../../Models/DatabaseModels/Monitor";
import MonitorStatus from "../../../../Models/DatabaseModels/MonitorStatus";
import Project from "../../../../Models/DatabaseModels/Project";
import TelemetryIngestionKey from "../../../../Models/DatabaseModels/TelemetryIngestionKey";
import Semaphore, {
  SemaphoreLockTimeoutError,
  SemaphoreMutex,
} from "../../../../Server/Infrastructure/Semaphore";
import AlertSeverityService from "../../../../Server/Services/AlertSeverityService";
import DashboardService from "../../../../Server/Services/DashboardService";
import GlobalConfigService from "../../../../Server/Services/GlobalConfigService";
import IncidentSeverityService from "../../../../Server/Services/IncidentSeverityService";
import InstanceHealthLogService from "../../../../Server/Services/InstanceHealthLogService";
import MonitorService from "../../../../Server/Services/MonitorService";
import MonitorStatusService from "../../../../Server/Services/MonitorStatusService";
import ProjectService from "../../../../Server/Services/ProjectService";
import TelemetryIngestionKeyService from "../../../../Server/Services/TelemetryIngestionKeyService";
import logger, { OPERATOR_NOTICE } from "../../../../Server/Utils/Logger";
import SelfMonitoringSetup, {
  planSelfMonitoringMonitors,
  SELF_MONITORING_BUSY_MESSAGE,
  SELF_MONITORING_ON_CLOUD_MESSAGE,
  SelfMonitoringMonitorPlan,
} from "../../../../Server/Utils/SelfMonitoring/SelfMonitoringSetup";
import {
  DASHBOARD_TEMPLATE_MISC_DATA_KEY,
  DashboardTemplateType,
} from "../../../../Types/Dashboard/DashboardTemplates";
import BadDataException from "../../../../Types/Exception/BadDataException";
import { JSONObject } from "../../../../Types/JSON";
import MonitorType from "../../../../Types/Monitor/MonitorType";
import ObjectID from "../../../../Types/ObjectID";
import {
  readSelfMonitoringSettings,
  SELF_MONITORING_DASHBOARD_NAME,
  SELF_MONITORING_INGESTION_KEY_NAME,
  SELF_MONITORING_PROJECT_NAME,
  SelfMonitoringSettings,
} from "../../../../Types/SelfMonitoring/SelfMonitoring";
import {
  SELF_MONITORING_ALERT_RULES,
  SelfMonitoringAlertRule,
} from "../../../../Types/SelfMonitoring/SelfMonitoringAlertRules";
import TelemetryIngestionKeyType from "../../../../Types/Telemetry/TelemetryIngestionKeyType";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * TURNING ON AND OFF ADMIN DASHBOARD > SETTINGS > MONITOR THIS ONEUPTIME
 * (#12833), against a server kept in memory.
 *
 * On makes a project, a Server ingestion key, a dashboard from the
 * OneUptime template and a monitor for each alert to start from - each
 * opening an alert, never an incident - or finds again what it made, by the
 * ids it keeps: never a project by its name, which anyone may give theirs.
 * What a master admin deleted stays deleted; a project that is gone is made
 * again with all of it. Off keeps everything. One master admin at a time.
 */

const ADMIN_ID: ObjectID = ObjectID.generate();
const OTHER_ADMIN_ID: ObjectID = ObjectID.generate();

interface World {
  settings: unknown;
  writes: Array<SelfMonitoringSettings>;
  projects: Map<string, { name: string; ownerId: string }>;
  keys: Map<string, TelemetryIngestionKey>;
  dashboards: Array<{ dashboard: Dashboard; miscDataProps: unknown }>;
  monitors: Array<Monitor>;
  logs: Array<InstanceHealthLog>;
  locks: number;
  releases: number;
}

let world: World;

const OPERATIONAL: MonitorStatus = new MonitorStatus();
const DEGRADED: MonitorStatus = new MonitorStatus();
const OFFLINE: MonitorStatus = new MonitorStatus();
const INCIDENT_SEVERITY: IncidentSeverity = new IncidentSeverity();
const ALERT_SEVERITY: AlertSeverity = new AlertSeverity();

OPERATIONAL.id = ObjectID.generate();
OPERATIONAL.isOperationalState = true;
DEGRADED.id = ObjectID.generate();
OFFLINE.id = ObjectID.generate();
OFFLINE.isOfflineState = true;
INCIDENT_SEVERITY.id = ObjectID.generate();
ALERT_SEVERITY.id = ObjectID.generate();

const stored: () => SelfMonitoringSettings = (): SelfMonitoringSettings => {
  return readSelfMonitoringSettings(world.settings);
};

const keyIn: (data: {
  projectId: string;
  isEnabled?: boolean;
}) => TelemetryIngestionKey = (data: {
  projectId: string;
  isEnabled?: boolean;
}): TelemetryIngestionKey => {
  const key: TelemetryIngestionKey = new TelemetryIngestionKey();
  key.id = ObjectID.generate();
  key.projectId = new ObjectID(data.projectId);
  key.secretKey = ObjectID.generate();
  key.isEnabled = data.isEnabled !== false;
  world.keys.set(key.id.toString(), key);
  return key;
};

const projectIn: () => string = (): string => {
  const id: string = ObjectID.generate().toString();
  world.projects.set(id, {
    name: "Anything a master admin renamed it to",
    ownerId: OTHER_ADMIN_ID.toString(),
  });
  return id;
};

// Everything a turned-on OneUptime made, kept while it was off.
const madeBefore: () => SelfMonitoringSettings = (): SelfMonitoringSettings => {
  const projectId: string = projectIn();
  const settings: SelfMonitoringSettings = {
    enabled: false,
    projectId,
    telemetryIngestionKeyId: keyIn({ projectId }).id!.toString(),
    dashboardId: ObjectID.generate().toString(),
    monitorIds: [ObjectID.generate().toString()],
    changedAt: "2026-12-01T10:00:00.000Z",
    changedByUserId: OTHER_ADMIN_ID.toString(),
  };
  world.settings = { ...settings };
  return settings;
};

beforeEach(() => {
  mockIsBillingEnabled = false;
  world = {
    settings: null,
    writes: [],
    projects: new Map(),
    keys: new Map(),
    dashboards: [],
    monitors: [],
    logs: [],
    locks: 0,
    releases: 0,
  };

  for (const level of ["info", "warn", "error", "debug"] as const) {
    jest.spyOn(logger, level).mockImplementation((() => {}) as never);
  }

  jest.spyOn(Semaphore, "lock").mockImplementation((async () => {
    world.locks++;
    return {} as SemaphoreMutex;
  }) as never);
  jest.spyOn(Semaphore, "release").mockImplementation((async () => {
    world.releases++;
  }) as never);

  jest
    .spyOn(GlobalConfigService, "findOneById")
    .mockImplementation((async () => {
      const config: GlobalConfig = new GlobalConfig();
      (config as unknown as { selfMonitoring: unknown }).selfMonitoring =
        world.settings;
      return config;
    }) as never);
  jest
    .spyOn(GlobalConfigService, "writeSelfMonitoring")
    .mockImplementation((async (settings: JSONObject) => {
      world.settings = JSON.parse(JSON.stringify(settings));
      world.writes.push(readSelfMonitoringSettings(settings));
    }) as never);

  jest.spyOn(ProjectService, "findOneById").mockImplementation((async (args: {
    id: ObjectID;
  }) => {
    if (!world.projects.has(args.id.toString())) {
      return null;
    }

    const project: Project = new Project();
    project.id = args.id;
    return project;
  }) as never);
  jest.spyOn(ProjectService, "create").mockImplementation((async (args: {
    data: Project;
    props: { userId: ObjectID; isRoot: boolean };
  }) => {
    args.data.id = ObjectID.generate();
    world.projects.set(args.data.id.toString(), {
      name: args.data.name!,
      ownerId: args.props.userId.toString(),
    });
    return args.data;
  }) as never);

  jest
    .spyOn(TelemetryIngestionKeyService, "findOneBy")
    .mockImplementation((async (args: {
      query: { _id: string; projectId: ObjectID };
    }) => {
      const key: TelemetryIngestionKey | undefined = world.keys.get(
        args.query._id,
      );

      return key &&
        key.projectId!.toString() === args.query.projectId.toString()
        ? key
        : null;
    }) as never);
  jest
    .spyOn(TelemetryIngestionKeyService, "create")
    .mockImplementation((async (args: { data: TelemetryIngestionKey }) => {
      args.data.id = ObjectID.generate();
      args.data.secretKey = ObjectID.generate();
      args.data.isEnabled = true;
      world.keys.set(args.data.id.toString(), args.data);
      return args.data;
    }) as never);

  jest.spyOn(DashboardService, "findOneBy").mockImplementation((async (args: {
    query: { projectId: ObjectID; name: string };
  }) => {
    return (
      world.dashboards
        .map((made: { dashboard: Dashboard }) => {
          return made.dashboard;
        })
        .find((dashboard: Dashboard) => {
          return (
            dashboard.projectId!.toString() ===
              args.query.projectId.toString() &&
            dashboard.name === args.query.name
          );
        }) || null
    );
  }) as never);
  jest.spyOn(DashboardService, "create").mockImplementation((async (args: {
    data: Dashboard;
    miscDataProps: unknown;
  }) => {
    args.data.id = ObjectID.generate();
    world.dashboards.push({
      dashboard: args.data,
      miscDataProps: args.miscDataProps,
    });
    return args.data;
  }) as never);

  jest
    .spyOn(MonitorStatusService, "findBy")
    .mockResolvedValue([OPERATIONAL, DEGRADED, OFFLINE]);
  jest
    .spyOn(IncidentSeverityService, "findBy")
    .mockResolvedValue([INCIDENT_SEVERITY]);
  jest
    .spyOn(AlertSeverityService, "findBy")
    .mockResolvedValue([ALERT_SEVERITY]);
  jest.spyOn(MonitorService, "create").mockImplementation((async (args: {
    data: Monitor;
  }) => {
    args.data.id = ObjectID.generate();
    world.monitors.push(args.data);
    return args.data;
  }) as never);

  jest
    .spyOn(InstanceHealthLogService, "create")
    .mockImplementation((async (args: { data: InstanceHealthLog }) => {
      world.logs.push(args.data);
      return args.data;
    }) as never);
});

afterEach(() => {
  mockIsBillingEnabled = false;
  jest.restoreAllMocks();
});

describe("the monitors Monitor This OneUptime starts with", () => {
  test("are one Metrics monitor for each alert to start from, by its name", () => {
    const plan: Array<SelfMonitoringMonitorPlan> = planSelfMonitoringMonitors();

    expect(
      plan.map((item: SelfMonitoringMonitorPlan) => {
        return item.name;
      }),
    ).toEqual(
      SELF_MONITORING_ALERT_RULES.map((rule: SelfMonitoringAlertRule) => {
        return rule.alert;
      }),
    );
  });
});

describe("turning on Monitor This OneUptime", () => {
  test("on a fresh install makes a project, a key, a dashboard and the monitors, and sends with them", async () => {
    const settings: SelfMonitoringSettings = await SelfMonitoringSetup.turnOn({
      userId: ADMIN_ID,
    });

    // A project, whose owner is the master admin who turned it on.
    expect([...world.projects.values()]).toEqual([
      { name: SELF_MONITORING_PROJECT_NAME, ownerId: ADMIN_ID.toString() },
    ]);
    const projectId: string = [...world.projects.keys()][0]!;

    // A Server key in it.
    const key: TelemetryIngestionKey = world.keys.get(
      settings.telemetryIngestionKeyId!,
    )!;
    expect(key.projectId!.toString()).toBe(projectId);
    expect(key.name).toBe(SELF_MONITORING_INGESTION_KEY_NAME);
    expect(key.keyType).toBe(TelemetryIngestionKeyType.Server);

    // A dashboard made from the OneUptime template.
    expect(world.dashboards).toHaveLength(1);
    expect(world.dashboards[0]!.dashboard.name).toBe(
      SELF_MONITORING_DASHBOARD_NAME,
    );
    expect(world.dashboards[0]!.miscDataProps).toEqual({
      [DASHBOARD_TEMPLATE_MISC_DATA_KEY]: DashboardTemplateType.OneUptime,
    });

    // A Metrics monitor for each alert to start from.
    expect(
      world.monitors.map((monitor: Monitor) => {
        return [monitor.name, monitor.monitorType];
      }),
    ).toEqual(
      SELF_MONITORING_ALERT_RULES.map((rule: SelfMonitoringAlertRule) => {
        return [rule.alert, MonitorType.Metrics];
      }),
    );

    expect(settings).toEqual({
      enabled: true,
      projectId,
      telemetryIngestionKeyId: key.id!.toString(),
      dashboardId: world.dashboards[0]!.dashboard.id!.toString(),
      monitorIds: world.monitors.map((monitor: Monitor) => {
        return monitor.id!.toString();
      }),
      changedAt: expect.any(String),
      changedByUserId: ADMIN_ID.toString(),
    });
    expect(stored()).toEqual(settings);
  });

  test("its monitors open alerts, never incidents", async () => {
    await SelfMonitoringSetup.turnOn({ userId: ADMIN_ID });

    expect(world.monitors.length).toBeGreaterThan(0);

    for (const monitor of world.monitors) {
      const steps: string = JSON.stringify(monitor.monitorSteps!.toJSON());

      expect(steps).toContain(ALERT_SEVERITY.id!.toString());
      expect(steps).not.toContain(INCIDENT_SEVERITY.id!.toString());
    }
  });

  test("writes down each thing as soon as it is made, so a setup that stops half way is taken up where it stopped", async () => {
    await SelfMonitoringSetup.turnOn({ userId: ADMIN_ID });

    // Off until the last write, which turns it on.
    expect(
      world.writes.map((write: SelfMonitoringSettings) => {
        return {
          enabled: write.enabled,
          project: Boolean(write.projectId),
          key: Boolean(write.telemetryIngestionKeyId),
          dashboard: Boolean(write.dashboardId),
          monitors: write.monitorIds.length > 0,
        };
      }),
    ).toEqual([
      {
        enabled: false,
        project: true,
        key: false,
        dashboard: false,
        monitors: false,
      },
      {
        enabled: false,
        project: true,
        key: true,
        dashboard: false,
        monitors: false,
      },
      {
        enabled: false,
        project: true,
        key: true,
        dashboard: true,
        monitors: false,
      },
      {
        enabled: false,
        project: true,
        key: true,
        dashboard: true,
        monitors: true,
      },
      {
        enabled: true,
        project: true,
        key: true,
        dashboard: true,
        monitors: true,
      },
    ]);
  });

  test("a setup that stopped half way makes only what is missing", async () => {
    const projectId: string = projectIn();
    const keyId: string = keyIn({ projectId }).id!.toString();
    world.settings = {
      enabled: false,
      projectId,
      telemetryIngestionKeyId: keyId,
    };

    const settings: SelfMonitoringSettings = await SelfMonitoringSetup.turnOn({
      userId: ADMIN_ID,
    });

    expect(world.projects.size).toBe(1);
    expect(TelemetryIngestionKeyService.create).not.toHaveBeenCalled();
    expect(world.dashboards).toHaveLength(1);
    expect(world.monitors).toHaveLength(SELF_MONITORING_ALERT_RULES.length);
    expect(settings.projectId).toBe(projectId);
    expect(settings.telemetryIngestionKeyId).toBe(keyId);
    expect(settings.enabled).toBe(true);
  });

  test("turned on again uses what it made, and makes nothing", async () => {
    const before: SelfMonitoringSettings = madeBefore();

    const settings: SelfMonitoringSettings = await SelfMonitoringSetup.turnOn({
      userId: ADMIN_ID,
    });

    expect(ProjectService.create).not.toHaveBeenCalled();
    expect(TelemetryIngestionKeyService.create).not.toHaveBeenCalled();
    expect(DashboardService.create).not.toHaveBeenCalled();
    expect(MonitorService.create).not.toHaveBeenCalled();
    expect(settings).toEqual({
      ...before,
      enabled: true,
      changedAt: expect.any(String),
      changedByUserId: ADMIN_ID.toString(),
    });
  });

  test("never uses a project found by its name, which anyone may give theirs", async () => {
    // Someone's own project, named as OneUptime names its own.
    world.projects.set(ObjectID.generate().toString(), {
      name: SELF_MONITORING_PROJECT_NAME,
      ownerId: OTHER_ADMIN_ID.toString(),
    });

    const settings: SelfMonitoringSettings = await SelfMonitoringSetup.turnOn({
      userId: ADMIN_ID,
    });

    expect(world.projects.size).toBe(2);
    expect(world.projects.get(settings.projectId!)!.ownerId).toBe(
      ADMIN_ID.toString(),
    );
  });

  test("a project that is gone is made again, with all of it, and nothing of the old one is used", async () => {
    const before: SelfMonitoringSettings = madeBefore();
    world.projects.delete(before.projectId!);

    const settings: SelfMonitoringSettings = await SelfMonitoringSetup.turnOn({
      userId: ADMIN_ID,
    });

    expect(settings.projectId).not.toBe(before.projectId);
    expect(settings.telemetryIngestionKeyId).not.toBe(
      before.telemetryIngestionKeyId,
    );
    expect(settings.dashboardId).not.toBe(before.dashboardId);
    expect(settings.monitorIds).not.toContain(before.monitorIds[0]);
    expect(world.dashboards).toHaveLength(1);
    expect(world.monitors).toHaveLength(SELF_MONITORING_ALERT_RULES.length);
    expect(
      world.keys.get(settings.telemetryIngestionKeyId!)!.projectId!.toString(),
    ).toBe(settings.projectId);
  });

  test("a key deleted, turned off or expired is replaced by a new one, and nothing else is made", async () => {
    for (const spoil of [
      (key: TelemetryIngestionKey): void => {
        world.keys.delete(key.id!.toString());
      },
      (key: TelemetryIngestionKey): void => {
        key.isEnabled = false;
      },
      (key: TelemetryIngestionKey): void => {
        key.expiresAt = new Date(Date.now() - 60 * 1000);
      },
    ]) {
      const before: SelfMonitoringSettings = madeBefore();
      spoil(world.keys.get(before.telemetryIngestionKeyId!)!);

      const settings: SelfMonitoringSettings = await SelfMonitoringSetup.turnOn(
        { userId: ADMIN_ID },
      );

      expect(settings.telemetryIngestionKeyId).not.toBe(
        before.telemetryIngestionKeyId,
      );
      expect(settings.projectId).toBe(before.projectId);
      expect(settings.dashboardId).toBe(before.dashboardId);
      expect(settings.monitorIds).toEqual(before.monitorIds);
    }

    expect(ProjectService.create).not.toHaveBeenCalled();
    expect(DashboardService.create).not.toHaveBeenCalled();
    expect(MonitorService.create).not.toHaveBeenCalled();
  });

  test("a dashboard and monitors a master admin deleted stay deleted", async () => {
    // madeBefore keeps ids of a dashboard and a monitor that are not there.
    madeBefore();

    await SelfMonitoringSetup.turnOn({ userId: ADMIN_ID });

    expect(DashboardService.create).not.toHaveBeenCalled();
    expect(MonitorService.create).not.toHaveBeenCalled();
  });

  test("a dashboard that cannot be made leaves the rest of the setup as it is", async () => {
    jest
      .spyOn(DashboardService, "create")
      .mockRejectedValue(new Error("the template could not be read"));

    const settings: SelfMonitoringSettings = await SelfMonitoringSetup.turnOn({
      userId: ADMIN_ID,
    });

    expect(settings.enabled).toBe(true);
    expect(settings.dashboardId).toBeNull();
    expect(world.monitors).toHaveLength(SELF_MONITORING_ALERT_RULES.length);
    expect(logger.warn).toHaveBeenCalledWith(
      expect.stringContaining("could not make its dashboard"),
    );
  });

  test("a monitor that cannot be made leaves the others, which are made", async () => {
    let calls: number = 0;
    jest.spyOn(MonitorService, "create").mockImplementation((async (args: {
      data: Monitor;
    }) => {
      calls++;

      if (calls === 1) {
        throw new Error("the first one could not be made");
      }

      args.data.id = ObjectID.generate();
      world.monitors.push(args.data);
      return args.data;
    }) as never);

    const settings: SelfMonitoringSettings = await SelfMonitoringSetup.turnOn({
      userId: ADMIN_ID,
    });

    expect(settings.monitorIds).toHaveLength(
      SELF_MONITORING_ALERT_RULES.length - 1,
    );
    expect(logger.warn).toHaveBeenCalledWith(
      expect.stringContaining(
        `could not make the monitor ${SELF_MONITORING_ALERT_RULES[0]!.alert}`,
      ),
    );
  });

  test("a project with no operational or offline status gets no monitors, and the rest is set up", async () => {
    jest.spyOn(MonitorStatusService, "findBy").mockResolvedValue([DEGRADED]);

    const settings: SelfMonitoringSettings = await SelfMonitoringSetup.turnOn({
      userId: ADMIN_ID,
    });

    expect(MonitorService.create).not.toHaveBeenCalled();
    expect(settings.monitorIds).toEqual([]);
    expect(settings.enabled).toBe(true);
    expect(settings.dashboardId).not.toBeNull();
  });

  test("is said in the server's log and in Instance Logs", async () => {
    const settings: SelfMonitoringSettings = await SelfMonitoringSetup.turnOn({
      userId: ADMIN_ID,
    });

    expect(logger.info).toHaveBeenCalledWith(
      expect.stringContaining("turned on Monitor This OneUptime"),
      OPERATOR_NOTICE,
    );
    expect(world.logs).toHaveLength(1);
    expect(world.logs[0]!.eventType).toBe(
      InstanceHealthLogEventType.SelfMonitoringTurnedOn,
    );
    expect(world.logs[0]!.status).toBe(InstanceHealthLogStatus.Succeeded);
    expect(readSelfMonitoringSettings(world.logs[0]!.metadata)).toEqual(
      settings,
    );
  });

  test("an Instance Logs entry that cannot be written never undoes it", async () => {
    jest
      .spyOn(InstanceHealthLogService, "create")
      .mockRejectedValue(new Error("PostgreSQL is busy"));

    const settings: SelfMonitoringSettings = await SelfMonitoringSetup.turnOn({
      userId: ADMIN_ID,
    });

    expect(settings.enabled).toBe(true);
    expect(stored().enabled).toBe(true);
    expect(logger.error).toHaveBeenCalled();
  });

  test("is refused on OneUptime Cloud, which its own team watches, and makes nothing", async () => {
    mockIsBillingEnabled = true;

    await expect(
      SelfMonitoringSetup.turnOn({ userId: ADMIN_ID }),
    ).rejects.toEqual(new BadDataException(SELF_MONITORING_ON_CLOUD_MESSAGE));

    expect(world.locks).toBe(0);
    expect(ProjectService.create).not.toHaveBeenCalled();
    expect(world.writes).toEqual([]);
  });
});

describe("one master admin at a time", () => {
  test("another master admin turning it on or off right now is told to try again, and nothing is made", async () => {
    jest
      .spyOn(Semaphore, "lock")
      .mockRejectedValue(new SemaphoreLockTimeoutError("taken"));

    await expect(
      SelfMonitoringSetup.turnOn({ userId: ADMIN_ID }),
    ).rejects.toEqual(new BadDataException(SELF_MONITORING_BUSY_MESSAGE));
    await expect(
      SelfMonitoringSetup.turnOff({ userId: ADMIN_ID }),
    ).rejects.toEqual(new BadDataException(SELF_MONITORING_BUSY_MESSAGE));

    expect(ProjectService.create).not.toHaveBeenCalled();
    expect(world.writes).toEqual([]);
  });

  test("Valkey out of reach sets it up without the lock rather than not at all", async () => {
    jest
      .spyOn(Semaphore, "lock")
      .mockRejectedValue(new Error("connect ECONNREFUSED"));

    const settings: SelfMonitoringSettings = await SelfMonitoringSetup.turnOn({
      userId: ADMIN_ID,
    });

    expect(settings.enabled).toBe(true);
    expect(Semaphore.release).not.toHaveBeenCalled();
    expect(logger.warn).toHaveBeenCalledWith(
      expect.stringContaining("could not take the lock"),
    );
  });

  test("the lock is given back when it is done, and when it fails", async () => {
    await SelfMonitoringSetup.turnOn({ userId: ADMIN_ID });
    expect(world.releases).toBe(1);

    world.settings = null;
    jest
      .spyOn(ProjectService, "create")
      .mockRejectedValue(new Error("the project could not be made"));

    await expect(
      SelfMonitoringSetup.turnOn({ userId: ADMIN_ID }),
    ).rejects.toThrow("the project could not be made");
    expect(world.releases).toBe(2);
    expect(world.locks).toBe(2);
  });
});

describe("turning off Monitor This OneUptime", () => {
  test("stops it and keeps what it made, so on again uses the same project", async () => {
    const before: SelfMonitoringSettings = madeBefore();
    world.settings = { ...before, enabled: true };

    const settings: SelfMonitoringSettings = await SelfMonitoringSetup.turnOff({
      userId: ADMIN_ID,
    });

    expect(settings).toEqual({
      ...before,
      enabled: false,
      changedAt: expect.any(String),
      changedByUserId: ADMIN_ID.toString(),
    });
    expect(stored()).toEqual(settings);
    expect(world.logs[0]!.eventType).toBe(
      InstanceHealthLogEventType.SelfMonitoringTurnedOff,
    );
    expect(logger.info).toHaveBeenCalledWith(
      expect.stringContaining("turned off Monitor This OneUptime"),
      OPERATOR_NOTICE,
    );
  });

  test("works on OneUptime Cloud too, so it can always be stopped", async () => {
    mockIsBillingEnabled = true;
    world.settings = { enabled: true };

    const settings: SelfMonitoringSettings = await SelfMonitoringSetup.turnOff({
      userId: ADMIN_ID,
    });

    expect(settings.enabled).toBe(false);
  });
});
