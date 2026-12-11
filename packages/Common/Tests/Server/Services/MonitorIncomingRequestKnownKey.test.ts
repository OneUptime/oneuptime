import MonitorService from "../../../Server/Services/MonitorService";
import StatusPageResourceService from "../../../Server/Services/StatusPageResourceService";
import NetworkDeviceService from "../../../Server/Services/NetworkDeviceService";
import MonitorEvaluationConfigCache from "../../../Server/Utils/Monitor/MonitorEvaluationConfigCache";
import IncomingRequestKnownKeyStore from "../../../Server/Utils/Monitor/IncomingRequestKnownKeyStore";
import MonitorSecretKeyCache, {
  MonitorSecretKeyKind,
} from "../../../Server/Utils/Monitor/MonitorSecretKeyCache";
import OpenStackMonitorDependencies from "../../../Server/Utils/OpenStack/OpenStackMonitorDependencies";
import MonitorFirstMeasured from "../../../Server/Utils/Monitor/MonitorFirstMeasured";
import ProjectMilestoneService from "../../../Server/Services/ProjectMilestoneService";
import ProductAnalytics from "../../../Server/Utils/ProductAnalytics";
import MonitorStatusTimelineService from "../../../Server/Services/MonitorStatusTimelineService";
import MonitorFeedService from "../../../Server/Services/MonitorFeedService";
import MonitorOwnerUserService from "../../../Server/Services/MonitorOwnerUserService";
import MonitorOwnerTeamService from "../../../Server/Services/MonitorOwnerTeamService";
import MonitorLabelRuleEngineService from "../../../Server/Services/MonitorLabelRuleEngineService";
import MonitorOwnerRuleEngineService from "../../../Server/Services/MonitorOwnerRuleEngineService";
import ServiceLevelObjectiveMonitorRuleEngineService from "../../../Server/Services/ServiceLevelObjectiveMonitorRuleEngineService";
import StatusPageMonitorRuleEngineService from "../../../Server/Services/StatusPageMonitorRuleEngineService";
import WorkspaceNotificationRuleService from "../../../Server/Services/WorkspaceNotificationRuleService";
import WorkspaceCreatedMessageFirst from "../../../Server/Utils/Workspace/WorkspaceCreatedMessageFirst";
import WorkspaceRuleOwnersOnCreate from "../../../Server/Utils/Workspace/WorkspaceRuleOwnersOnCreate";
import CreateBy from "../../../Server/Types/Database/CreateBy";
import DeleteBy from "../../../Server/Types/Database/DeleteBy";
import UpdateBy from "../../../Server/Types/Database/UpdateBy";
import {
  OnCreate,
  OnDelete,
  OnUpdate,
} from "../../../Server/Types/Database/Hooks";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import LIMIT_MAX from "../../../Types/Database/LimitMax";
import MonitorType from "../../../Types/Monitor/MonitorType";
import ObjectID from "../../../Types/ObjectID";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * MonitorService keeps IncomingRequestKnownKeyStore and MonitorSecretKeyCache
 * in sync across the Incoming Request monitor lifecycle:
 *
 *   - onCreateSuccess registers a new Incoming Request monitor's URL key
 *     inline before the create returns, so the very first request hits edge
 *     secret enforcement and gets 401 instead of 200;
 *   - onBeforeUpdate + onUpdateSuccess forget the old key and remember the
 *     new key when incomingRequestSecretKey is rotated, with zero extra DB
 *     queries on updates that do not touch incomingRequestSecretKey;
 *   - onBeforeDelete + onDeleteSuccess forget deleted monitors' keys.
 */

jest.mock("../../../Server/Utils/Logger");

const PROJECT_ID: ObjectID = new ObjectID(
  "aaaa0000-0000-4000-8000-000000000001",
);
const MONITOR_ID: ObjectID = new ObjectID(
  "bbbb0000-0000-4000-8000-000000000001",
);
const STATUS_ID: ObjectID = new ObjectID(
  "cccc0000-0000-4000-8000-000000000001",
);
const SECRET_KEY: ObjectID = new ObjectID(
  "dddd0000-0000-4000-8000-000000000001",
);
const NEW_SECRET_KEY: ObjectID = new ObjectID(
  "dddd0000-0000-4000-8000-000000000002",
);

type PrivateMonitorService = {
  onCreateSuccess: (
    onCreate: OnCreate<Monitor>,
    createdItem: Monitor,
  ) => Promise<Monitor>;
  onBeforeUpdate: (updateBy: UpdateBy<Monitor>) => Promise<OnUpdate<Monitor>>;
  onUpdateSuccess: (
    onUpdate: OnUpdate<Monitor>,
    updatedItemIds: Array<ObjectID>,
  ) => Promise<OnUpdate<Monitor>>;
  onBeforeDelete: (deleteBy: DeleteBy<Monitor>) => Promise<OnDelete<Monitor>>;
  onDeleteSuccess: (
    onDelete: OnDelete<Monitor>,
    itemIdsBeforeDelete: Array<ObjectID>,
  ) => Promise<OnDelete<Monitor>>;
};

const serviceHooks: PrivateMonitorService =
  MonitorService as unknown as PrivateMonitorService;

let rememberKey: ReturnType<typeof jest.spyOn>;
let forgetKey: ReturnType<typeof jest.spyOn>;
let setMonitorCache: ReturnType<typeof jest.spyOn>;
let forgetMonitorCache: ReturnType<typeof jest.spyOn>;

function makeIncomingMonitor(overrides?: Partial<Monitor>): Monitor {
  const monitor: Monitor = new Monitor(MONITOR_ID);
  monitor.projectId = PROJECT_ID;
  monitor.name = "Manual test monitor";
  monitor.monitorType = MonitorType.IncomingRequest;
  monitor.currentMonitorStatusId = STATUS_ID;
  monitor.incomingRequestSecretKey = SECRET_KEY;
  monitor.isArchived = false;
  monitor.disableActiveMonitoring = false;
  monitor.disableActiveMonitoringBecauseOfManualIncident = false;
  monitor.disableActiveMonitoringBecauseOfScheduledMaintenanceEvent = false;
  Object.assign(monitor, overrides || {});
  return monitor;
}

beforeEach(() => {
  rememberKey = jest
    .spyOn(IncomingRequestKnownKeyStore, "remember")
    .mockResolvedValue(undefined);
  forgetKey = jest
    .spyOn(IncomingRequestKnownKeyStore, "forget")
    .mockResolvedValue(undefined);
  setMonitorCache = jest
    .spyOn(MonitorSecretKeyCache, "setMonitor")
    .mockResolvedValue(undefined);
  forgetMonitorCache = jest
    .spyOn(MonitorSecretKeyCache, "forget")
    .mockResolvedValue(undefined);

  jest
    .spyOn(MonitorEvaluationConfigCache, "invalidateMonitors")
    .mockResolvedValue(undefined);
  jest.spyOn(ProductAnalytics, "captureForUser").mockImplementation(() => {
    return undefined;
  });
  jest
    .spyOn(ProjectMilestoneService, "reachInBackground")
    .mockImplementation(() => {
      return undefined;
    });
  jest
    .spyOn(OpenStackMonitorDependencies, "linkMonitor")
    .mockResolvedValue(undefined);
  // Not a manual monitor: nothing is stamped, as the real check answers.
  jest
    .spyOn(MonitorFirstMeasured, "stampManualMonitorOnCreate")
    .mockResolvedValue(false);
  jest
    .spyOn(MonitorService, "changeMonitorStatus")
    .mockResolvedValue(undefined);
  jest
    .spyOn(MonitorService, "refreshMonitorProbeStatus")
    .mockResolvedValue(undefined);
  jest
    .spyOn(MonitorStatusTimelineService, "create")
    .mockResolvedValue(undefined as never);
  jest
    .spyOn(MonitorFeedService, "createMonitorFeedItem")
    .mockResolvedValue(undefined as never);
  jest.spyOn(MonitorOwnerUserService, "findBy").mockResolvedValue([] as never);
  jest.spyOn(MonitorOwnerTeamService, "findBy").mockResolvedValue([] as never);
  jest
    .spyOn(MonitorLabelRuleEngineService, "applyRulesToMonitor")
    .mockResolvedValue(undefined as never);
  jest
    .spyOn(MonitorOwnerRuleEngineService, "applyRulesToMonitor")
    .mockResolvedValue(undefined as never);
  jest
    .spyOn(ServiceLevelObjectiveMonitorRuleEngineService, "syncSlosForMonitor")
    .mockResolvedValue(undefined as never);
  jest
    .spyOn(StatusPageMonitorRuleEngineService, "syncRulesForMonitor")
    .mockResolvedValue(undefined as never);
  jest
    .spyOn(WorkspaceNotificationRuleService, "archiveWorkspaceChannels")
    .mockResolvedValue(undefined as never);
  jest
    .spyOn(WorkspaceCreatedMessageFirst, "hold")
    .mockResolvedValue(undefined as never);
  jest
    .spyOn(WorkspaceCreatedMessageFirst, "postHeld")
    .mockResolvedValue(undefined as never);
  jest
    .spyOn(WorkspaceRuleOwnersOnCreate, "waitForOwnersOfCreate")
    .mockResolvedValue(undefined as never);
  jest
    .spyOn(
      MonitorService as unknown as {
        handleWorkspaceOperationsAsync: () => Promise<void>;
      },
      "handleWorkspaceOperationsAsync",
    )
    .mockResolvedValue(undefined);
  jest
    .spyOn(StatusPageResourceService, "deleteBy")
    .mockResolvedValue(0 as never);
  jest.spyOn(NetworkDeviceService, "findBy").mockResolvedValue([] as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("MonitorService.onCreateSuccess", () => {
  test("registers a new Incoming Request monitor's key in IncomingRequestKnownKeyStore and MonitorSecretKeyCache inline", async () => {
    const monitor: Monitor = makeIncomingMonitor();
    const createBy: CreateBy<Monitor> = {
      data: monitor,
      props: { isRoot: true, tenantId: PROJECT_ID },
    };

    await serviceHooks.onCreateSuccess(
      { createBy, carryForward: { feedStartsAt: new Date() } },
      monitor,
    );

    expect(rememberKey).toHaveBeenCalledWith(SECRET_KEY.toString());
    expect(setMonitorCache).toHaveBeenCalledWith({
      kind: MonitorSecretKeyKind.IncomingRequest,
      secretKey: SECRET_KEY.toString(),
      monitor: {
        monitorId: MONITOR_ID,
        projectId: PROJECT_ID,
      },
    });
  });

  test("registers a paused Incoming Request monitor's key as known without putting it in MonitorSecretKeyCache", async () => {
    const monitor: Monitor = makeIncomingMonitor({
      disableActiveMonitoring: true,
    });
    const createBy: CreateBy<Monitor> = {
      data: monitor,
      props: { isRoot: true, tenantId: PROJECT_ID },
    };

    await serviceHooks.onCreateSuccess(
      { createBy, carryForward: { feedStartsAt: new Date() } },
      monitor,
    );

    expect(rememberKey).toHaveBeenCalledWith(SECRET_KEY.toString());
    expect(setMonitorCache).not.toHaveBeenCalled();
  });

  test("does not touch incoming request key stores for other monitor types", async () => {
    const monitor: Monitor = makeIncomingMonitor({
      monitorType: MonitorType.Website,
    });
    delete monitor.incomingRequestSecretKey;
    const createBy: CreateBy<Monitor> = {
      data: monitor,
      props: { isRoot: true, tenantId: PROJECT_ID },
    };

    await serviceHooks.onCreateSuccess(
      { createBy, carryForward: { feedStartsAt: new Date() } },
      monitor,
    );

    expect(rememberKey).not.toHaveBeenCalled();
    expect(setMonitorCache).not.toHaveBeenCalled();
  });
});

describe("MonitorService key rotation on update", () => {
  test("forgets the previous key and remembers the rotated key", async () => {
    const existing: Monitor = makeIncomingMonitor();

    jest.spyOn(MonitorService, "findBy").mockResolvedValue([existing] as never);
    jest
      .spyOn(MonitorService, "findOneById")
      .mockResolvedValue(existing as never);

    const updateBy: UpdateBy<Monitor> = {
      query: { _id: MONITOR_ID },
      data: { incomingRequestSecretKey: NEW_SECRET_KEY },
      limit: 1,
      skip: 0,
      props: { isRoot: true, tenantId: PROJECT_ID },
    };

    const onUpdate: OnUpdate<Monitor> =
      await serviceHooks.onBeforeUpdate(updateBy);

    await serviceHooks.onUpdateSuccess(onUpdate, [MONITOR_ID]);

    expect(forgetMonitorCache).toHaveBeenCalledWith({
      kind: MonitorSecretKeyKind.IncomingRequest,
      secretKey: SECRET_KEY.toString(),
    });
    expect(forgetKey).toHaveBeenCalledWith(SECRET_KEY.toString());
    expect(rememberKey).toHaveBeenCalledWith(NEW_SECRET_KEY.toString());
  });

  test("does not touch incoming request key stores when updating unrelated fields", async () => {
    const existing: Monitor = makeIncomingMonitor();

    jest.spyOn(MonitorService, "findBy").mockResolvedValue([existing] as never);
    jest
      .spyOn(MonitorService, "findOneById")
      .mockResolvedValue(existing as never);

    const updateBy: UpdateBy<Monitor> = {
      query: { _id: MONITOR_ID },
      data: { name: "Renamed" },
      limit: 1,
      skip: 0,
      props: { isRoot: true, tenantId: PROJECT_ID },
    };

    const onUpdate: OnUpdate<Monitor> =
      await serviceHooks.onBeforeUpdate(updateBy);

    await serviceHooks.onUpdateSuccess(onUpdate, [MONITOR_ID]);

    expect(forgetMonitorCache).not.toHaveBeenCalled();
    expect(forgetKey).not.toHaveBeenCalled();
    expect(rememberKey).not.toHaveBeenCalled();
  });
});

describe("MonitorService key cleanup on delete", () => {
  test("forgets deleted Incoming Request monitors' keys in onDeleteSuccess", async () => {
    const deleted: Monitor = makeIncomingMonitor();

    jest.spyOn(MonitorService, "findBy").mockResolvedValue([deleted] as never);

    const deleteBy: DeleteBy<Monitor> = {
      query: { _id: MONITOR_ID },
      limit: LIMIT_MAX,
      skip: 0,
      props: { isRoot: true, tenantId: PROJECT_ID },
    } as DeleteBy<Monitor>;

    const onDelete: OnDelete<Monitor> =
      await serviceHooks.onBeforeDelete(deleteBy);

    await serviceHooks.onDeleteSuccess(onDelete, [MONITOR_ID]);

    expect(forgetMonitorCache).toHaveBeenCalledWith({
      kind: MonitorSecretKeyKind.IncomingRequest,
      secretKey: SECRET_KEY.toString(),
    });
    expect(forgetKey).toHaveBeenCalledWith(SECRET_KEY.toString());
  });
});
