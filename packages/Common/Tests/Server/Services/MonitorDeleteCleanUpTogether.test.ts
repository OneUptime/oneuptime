import MonitorService, {
  MONITORS_CLEANED_UP_PER_DELETE,
} from "../../../Server/Services/MonitorService";
import NetworkDeviceService from "../../../Server/Services/NetworkDeviceService";
import StatusPageResourceService from "../../../Server/Services/StatusPageResourceService";
import WorkspaceNotificationRuleService from "../../../Server/Services/WorkspaceNotificationRuleService";
import DeleteBy from "../../../Server/Types/Database/DeleteBy";
import { OnDelete } from "../../../Server/Types/Database/Hooks";
import logger, { LogAttributes } from "../../../Server/Utils/Logger";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import LIMIT_MAX from "../../../Types/Database/LimitMax";
import Dictionary from "../../../Types/Dictionary";
import ObjectID from "../../../Types/ObjectID";
import NotificationRuleWorkspaceChannel from "../../../Types/Workspace/NotificationRules/NotificationRuleWorkspaceChannel";
import WorkspaceType from "../../../Types/Workspace/WorkspaceType";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * DELETING MANY MONITORS CLEANS UP AFTER THEM TOGETHER (#12198).
 *
 * Before a monitor is deleted, MonitorService.onBeforeDelete deletes its
 * status page resources and archives the workspace channels it posts to.
 * It did both one monitor at a time: a delete of the monitor's resources -
 * a read of them, then the delete - and an archive that read the monitor
 * again for each workspace type (Slack, Microsoft Teams, Mattermost) to
 * find its channels. A delete of 1,000 monitors - a network alert policy's
 * monitors, a device's - made about 5,000 statements before the monitors'
 * own DELETE, nearly all of them for monitors with no channel at all.
 *
 * Now the monitors' resources go in one delete for up to
 * MONITORS_CLEANED_UP_PER_DELETE monitors, the channels each posts to are
 * read with the monitors themselves, and only a monitor that posts to a
 * channel is archived, as it was.
 *
 * Everything below the service boundary is spied: no database.
 * MonitorDeleteCleanUpPostgres.test.ts runs the hook on real rows.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "12198000-0000-4000-8000-000000000001",
);

const ARCHIVE_MESSAGE: string =
  "🗑️ This monitor is deleted. The channel is being archived.";

function monitorId(n: number): ObjectID {
  return new ObjectID(
    `12198000-0000-4000-8000-${n.toString(16).padStart(12, "0")}`,
  );
}

function channel(name: string): NotificationRuleWorkspaceChannel {
  return {
    id: `C-${name}`,
    name: name,
    workspaceType: WorkspaceType.Slack,
  } as unknown as NotificationRuleWorkspaceChannel;
}

// A monitor as the hook reads it: its project, and the channels it posts to.
function monitorRead(
  id: ObjectID,
  channels?: Array<NotificationRuleWorkspaceChannel> | null,
): Monitor {
  const monitor: Monitor = new Monitor(id);
  monitor.projectId = PROJECT_ID;

  if (channels !== undefined) {
    monitor.postUpdatesToWorkspaceChannels = channels as never;
  }

  return monitor;
}

function deleteBy(): DeleteBy<Monitor> {
  return {
    query: {
      projectId: PROJECT_ID,
    },
    limit: LIMIT_MAX,
    skip: 0,
    props: {
      isRoot: true,
    },
  } as DeleteBy<Monitor>;
}

function runOnBeforeDelete(): Promise<OnDelete<Monitor>> {
  return (
    MonitorService as unknown as {
      onBeforeDelete: (
        deleteBy: DeleteBy<Monitor>,
      ) => Promise<OnDelete<Monitor>>;
    }
  ).onBeforeDelete(deleteBy());
}

/*
 * The monitors a delete of many names: QueryHelper's uuid[] operator, a
 * TypeORM Raw carrying them as its one named parameter.
 */
function idsOfQuery(queryValue: unknown): Array<string> {
  const parameters: Record<string, unknown> | undefined = (
    queryValue as { objectLiteralParameters?: Record<string, unknown> }
  )?.objectLiteralParameters;

  const values: Array<unknown> | undefined = Object.values(
    parameters || {},
  ).find((parameter: unknown): boolean => {
    return Array.isArray(parameter);
  }) as Array<unknown> | undefined;

  return (values || []).map((value: unknown): string => {
    return String(value);
  });
}

function idsOf(ids: Array<ObjectID>): Array<string> {
  return ids.map((id: ObjectID): string => {
    return id.toString();
  });
}

let monitorsRead: ReturnType<typeof jest.spyOn>;
let resourcesDeleted: ReturnType<typeof jest.spyOn>;
let channelsArchived: ReturnType<typeof jest.spyOn>;
let loggerError: ReturnType<typeof jest.spyOn>;

// The monitors each delete of status page resources named, in order.
function resourceDeletes(): Array<Array<string>> {
  return resourcesDeleted.mock.calls.map(
    (call: Array<unknown>): Array<string> => {
      return idsOfQuery(
        (call[0] as { query: Dictionary<unknown> }).query["monitorId"],
      );
    },
  );
}

// The monitors whose channels were archived, in order.
function archivedMonitorIds(): Array<string> {
  return channelsArchived.mock.calls.map((call: Array<unknown>): string => {
    return (
      call[0] as { notificationFor: { monitorId: ObjectID } }
    ).notificationFor.monitorId.toString();
  });
}

function readingMonitors(monitors: Array<Monitor>): void {
  monitorsRead.mockResolvedValue(monitors as never);
}

beforeEach(() => {
  monitorsRead = jest
    .spyOn(MonitorService, "findBy")
    .mockResolvedValue([] as never);
  resourcesDeleted = jest
    .spyOn(StatusPageResourceService, "deleteBy")
    .mockResolvedValue(0 as never);
  channelsArchived = jest
    .spyOn(WorkspaceNotificationRuleService, "archiveWorkspaceChannels")
    .mockResolvedValue(undefined as never);
  jest.spyOn(NetworkDeviceService, "findBy").mockResolvedValue([] as never);
  loggerError = jest.spyOn(logger, "error").mockImplementation(() => {
    return undefined;
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("MonitorService.onBeforeDelete: the status page resources of the monitors deleted (#12198)", () => {
  test("go in one delete for all the monitors, as root, as each monitor's own delete took them", async () => {
    const ids: Array<ObjectID> = [monitorId(1), monitorId(2), monitorId(3)];
    readingMonitors(
      ids.map((id: ObjectID): Monitor => {
        return monitorRead(id);
      }),
    );

    await runOnBeforeDelete();

    expect(resourceDeletes()).toEqual([idsOf(ids)]);

    const call: {
      limit: number;
      skip: number;
      props: Dictionary<unknown>;
    } = resourcesDeleted.mock.calls[0]![0] as {
      limit: number;
      skip: number;
      props: Dictionary<unknown>;
    };
    expect(call.limit).toBe(LIMIT_MAX);
    expect(call.skip).toBe(0);
    expect(call.props).toEqual({ isRoot: true });
  });

  test(`a delete of ${MONITORS_CLEANED_UP_PER_DELETE + 1} monitors makes two deletes, of ${MONITORS_CLEANED_UP_PER_DELETE} and 1`, async () => {
    const ids: Array<ObjectID> = Array.from(
      { length: MONITORS_CLEANED_UP_PER_DELETE + 1 },
      (_value: unknown, index: number): ObjectID => {
        return monitorId(index + 1);
      },
    );
    readingMonitors(
      ids.map((id: ObjectID): Monitor => {
        return monitorRead(id);
      }),
    );

    await runOnBeforeDelete();

    expect(
      resourceDeletes().map((names: Array<string>): number => {
        return names.length;
      }),
    ).toEqual([MONITORS_CLEANED_UP_PER_DELETE, 1]);
    expect(resourceDeletes().flat()).toEqual(idsOf(ids));
    expect(channelsArchived).not.toHaveBeenCalled();
  });

  test("a delete that reaches LIMIT_MAX resources is made again, until one removes fewer", async () => {
    const ids: Array<ObjectID> = [monitorId(1), monitorId(2)];
    readingMonitors(
      ids.map((id: ObjectID): Monitor => {
        return monitorRead(id);
      }),
    );
    resourcesDeleted
      .mockResolvedValueOnce(LIMIT_MAX as never)
      .mockResolvedValueOnce(LIMIT_MAX as never)
      .mockResolvedValueOnce(17 as never);

    await runOnBeforeDelete();

    expect(resourceDeletes()).toEqual([idsOf(ids), idsOf(ids), idsOf(ids)]);
  });

  test("no monitor matched: nothing deleted, nothing archived", async () => {
    readingMonitors([]);

    await runOnBeforeDelete();

    expect(resourcesDeleted).not.toHaveBeenCalled();
    expect(channelsArchived).not.toHaveBeenCalled();
  });

  test("a delete of the resources that fails fails the monitors' delete, as before, and archives nothing", async () => {
    readingMonitors([monitorRead(monitorId(1), [channel("ops")])]);
    resourcesDeleted.mockRejectedValue(new Error("connection reset") as never);

    await expect(runOnBeforeDelete()).rejects.toThrow("connection reset");
    expect(channelsArchived).not.toHaveBeenCalled();
  });
});

describe("MonitorService.onBeforeDelete: the channels of the monitors deleted (#12198)", () => {
  test("the monitors are read with the channels they post to, in the one read the delete is held to", async () => {
    readingMonitors([monitorRead(monitorId(1))]);

    await runOnBeforeDelete();

    expect(monitorsRead).toHaveBeenCalledTimes(1);
    const select: Dictionary<unknown> = (
      monitorsRead.mock.calls[0]![0] as unknown as {
        select: Dictionary<unknown>;
      }
    ).select;
    expect(select["_id"]).toBe(true);
    expect(select["projectId"]).toBe(true);
    expect(select["postUpdatesToWorkspaceChannels"]).toBe(true);
  });

  test("only a monitor that posts to a channel is archived, with the message it always had", async () => {
    readingMonitors([
      monitorRead(monitorId(1), [channel("monitor-1")]),
      monitorRead(monitorId(2)),
      monitorRead(monitorId(3), null),
      monitorRead(monitorId(4), []),
      monitorRead(monitorId(5), [channel("monitor-5"), channel("ops")]),
    ]);

    await runOnBeforeDelete();

    expect(archivedMonitorIds()).toEqual(idsOf([monitorId(1), monitorId(5)]));

    for (const call of channelsArchived.mock.calls) {
      expect(call[0]).toEqual({
        projectId: PROJECT_ID,
        notificationFor: {
          monitorId: expect.any(ObjectID),
        },
        sendMessageBeforeArchiving: {
          _type: "WorkspacePayloadMarkdown",
          text: ARCHIVE_MESSAGE,
        },
      });
    }
  });

  test("a delete of monitors with no channel at all archives nothing", async () => {
    readingMonitors(
      Array.from({ length: 50 }, (_value: unknown, index: number): Monitor => {
        return monitorRead(monitorId(index + 1), index % 2 ? null : []);
      }),
    );

    await runOnBeforeDelete();

    expect(channelsArchived).not.toHaveBeenCalled();
    expect(resourcesDeleted).toHaveBeenCalledTimes(1);
  });

  test("an archive that fails is logged for its monitor, and the others are archived: the delete goes on", async () => {
    readingMonitors([
      monitorRead(monitorId(1), [channel("monitor-1")]),
      monitorRead(monitorId(2), [channel("monitor-2")]),
    ]);
    channelsArchived.mockRejectedValueOnce(new Error("Slack is down") as never);

    const onDelete: OnDelete<Monitor> = await runOnBeforeDelete();

    expect(archivedMonitorIds()).toEqual(idsOf([monitorId(1), monitorId(2)]));
    expect(onDelete.carryForward.monitors).toHaveLength(2);
    expect(
      loggerError.mock.calls.some((call: Array<unknown>): boolean => {
        return (
          ((call[1] || {}) as LogAttributes)["monitorId"] ===
            monitorId(1).toString() && String(call[0]).includes("Slack is down")
        );
      }),
    ).toBe(true);
  });

  test("the resources go before any channel is archived, as each monitor's did", async () => {
    readingMonitors([
      monitorRead(monitorId(1), [channel("monitor-1")]),
      monitorRead(monitorId(2)),
    ]);

    await runOnBeforeDelete();

    expect(resourcesDeleted.mock.invocationCallOrder[0]!).toBeLessThan(
      channelsArchived.mock.invocationCallOrder[0]!,
    );
  });

  test("a monitor with no project is neither archived nor in the way of the others", async () => {
    const withoutProject: Monitor = monitorRead(monitorId(1), [
      channel("monitor-1"),
    ]);
    delete withoutProject.projectId;

    readingMonitors([
      withoutProject,
      monitorRead(monitorId(2), [channel("monitor-2")]),
    ]);

    await runOnBeforeDelete();

    expect(resourceDeletes()).toEqual([idsOf([monitorId(1), monitorId(2)])]);
    expect(archivedMonitorIds()).toEqual(idsOf([monitorId(2)]));
  });
});
