import MonitorStatus from "../../../Models/DatabaseModels/MonitorStatus";
import MonitorService from "../../../Server/Services/MonitorService";
import MonitorStatusService from "../../../Server/Services/MonitorStatusService";
import NetworkSiteService, {
  MARK_SITES_OF_PROJECTS_DUE_SQL,
} from "../../../Server/Services/NetworkSiteService";
import CreateBy from "../../../Server/Types/Database/CreateBy";
import DeleteBy from "../../../Server/Types/Database/DeleteBy";
import {
  OnCreate,
  OnDelete,
  OnUpdate,
} from "../../../Server/Types/Database/Hooks";
import UpdateBy from "../../../Server/Types/Database/UpdateBy";
import ArchivableValueGuard from "../../../Server/Utils/Database/ArchivableValueGuard";
import StateOrderGuard from "../../../Server/Utils/Database/StateOrderGuard";
import logger from "../../../Server/Utils/Logger";
import OneUptimeDate from "../../../Types/Date";
import ObjectID from "../../../Types/ObjectID";
import { afterEach, beforeEach, describe, expect, it } from "@jest/globals";

/*
 * AN EDIT TO A PROJECT'S MONITOR STATUSES MARKS ITS NETWORK SITES DUE
 * (#12649).
 *
 * A network site rolls up to one of its project's monitor statuses, picked
 * by their priorities and by which is the operational and which the offline
 * one (NetworkSiteService.recomputeRollupForSite). Since #12374 a site is
 * rolled up only when something marks it due, or at its safety net, up to
 * twelve hours on. These are the edits that change what a site rolls up to
 * while no device changes, and each marks the sites of the status's project
 * due (NetworkSiteService.markSitesOfProjectsDue):
 *
 *   - a status added;
 *   - a status given another priority, by a write of its number or a move
 *     in its list;
 *   - a status made, or no longer made, the operational or the offline one;
 *   - a status deleted.
 *
 * A new name or color marks nothing, and nor does a write of the values a
 * status already has: Terraform and the settings form send them again on
 * every save. Postgres runs the statement, and the sweep after it, in
 * NetworkSiteRollupDuePostgres.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "12649000-0000-4000-8000-0000000000a1",
);
const OTHER_PROJECT_ID: ObjectID = new ObjectID(
  "12649000-0000-4000-8000-0000000000b1",
);
const DEGRADED_ID: ObjectID = new ObjectID(
  "12649000-0000-4000-8000-000000000002",
);
const OFFLINE_ID: ObjectID = new ObjectID(
  "12649000-0000-4000-8000-000000000003",
);
const ELSEWHERE_ID: ObjectID = new ObjectID(
  "12649000-0000-4000-8000-000000000012",
);

function status(data: {
  id: ObjectID;
  projectId?: ObjectID | undefined;
  priority: number;
  isOperationalState?: boolean | undefined;
  isOfflineState?: boolean | undefined;
}): MonitorStatus {
  const row: MonitorStatus = new MonitorStatus();
  row.id = data.id;
  row.projectId = data.projectId || PROJECT_ID;
  row.priority = data.priority;
  row.isOperationalState = Boolean(data.isOperationalState);
  row.isOfflineState = Boolean(data.isOfflineState);
  return row;
}

// The project's Degraded and Offline statuses, as they are before a write.
const DEGRADED: MonitorStatus = status({ id: DEGRADED_ID, priority: 2 });
const OFFLINE: MonitorStatus = status({
  id: OFFLINE_ID,
  priority: 3,
  isOfflineState: true,
});

/*
 * The hooks, as DatabaseService calls them. Typed here, as they are
 * protected.
 */
interface StatusHooks {
  onCreateSuccess: (
    onCreate: OnCreate<MonitorStatus>,
    createdItem: MonitorStatus,
  ) => Promise<MonitorStatus>;
  onBeforeUpdate: (
    updateBy: UpdateBy<MonitorStatus>,
  ) => Promise<OnUpdate<MonitorStatus>>;
  onUpdateSuccess: (
    onUpdate: OnUpdate<MonitorStatus>,
    updatedItemIds: Array<ObjectID>,
  ) => Promise<OnUpdate<MonitorStatus>>;
  onMoveInListSuccess: (data: {
    row: MonitorStatus;
    changedRows: Array<{ id: string; order: number }>;
    props: { isRoot: boolean };
  }) => Promise<void>;
  onBeforeDelete: (
    deleteBy: DeleteBy<MonitorStatus>,
  ) => Promise<OnDelete<MonitorStatus>>;
  onDeleteSuccess: (
    onDelete: OnDelete<MonitorStatus>,
    itemIdsBeforeDelete: Array<ObjectID>,
  ) => Promise<OnDelete<MonitorStatus>>;
}

const hooks: StatusHooks = MonitorStatusService as unknown as StatusHooks;

describe("MonitorStatusService: an edit to a project's statuses marks its network sites due (#12649)", () => {
  let markSitesOfProjectsDue: jest.SpyInstance;

  // The projects whose sites were marked due, each mark in its order.
  const markedProjects: () => Array<string> = (): Array<string> => {
    return markSitesOfProjectsDue.mock.calls.flatMap(
      (call: Array<any>): Array<string> => {
        return (call[0] as Array<ObjectID | undefined>)
          .filter((projectId: ObjectID | undefined): boolean => {
            return Boolean(projectId);
          })
          .map((projectId: ObjectID | undefined): string => {
            return projectId!.toString();
          });
      },
    );
  };

  beforeEach(() => {
    markSitesOfProjectsDue = jest
      .spyOn(NetworkSiteService, "markSitesOfProjectsDue")
      .mockResolvedValue(undefined as never);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  it("a status added marks the sites of its project", async () => {
    const created: MonitorStatus = status({
      id: ObjectID.generate(),
      priority: 3,
    });

    const returned: MonitorStatus = await hooks.onCreateSuccess(
      {
        createBy: {
          data: created,
          props: { isRoot: true },
        } as CreateBy<MonitorStatus>,
        carryForward: null,
      },
      created,
    );

    expect(returned).toBe(created);
    expect(markedProjects()).toEqual([PROJECT_ID.toString()]);
  });

  describe("an update", () => {
    let readRows: jest.SpyInstance;

    beforeEach(() => {
      jest
        .spyOn(ArchivableValueGuard, "beforeUpdate")
        .mockResolvedValue(undefined as never);
    });

    /*
     * An update of `data` to the statuses `before`, through both hooks: the
     * rows it writes are those of them in `written` (all, when not given).
     */
    async function update(data: {
      data: Record<string, unknown>;
      before: Array<MonitorStatus>;
      written?: Array<MonitorStatus> | undefined;
    }): Promise<void> {
      readRows = jest
        .spyOn(MonitorStatusService, "findRowsAndHoldUpdateToThem")
        .mockResolvedValue(data.before as never);

      const updateBy: UpdateBy<MonitorStatus> = {
        query: {},
        data: data.data,
        props: { isRoot: true },
      } as unknown as UpdateBy<MonitorStatus>;

      const onUpdate: OnUpdate<MonitorStatus> =
        await hooks.onBeforeUpdate(updateBy);

      expect(onUpdate.updateBy).toBe(updateBy);

      await hooks.onUpdateSuccess(
        onUpdate,
        (data.written || data.before).map((row: MonitorStatus): ObjectID => {
          return row.id!;
        }),
      );
    }

    it("of a status's priority marks the sites of its project, read from the status as it was", async () => {
      await update({ data: { priority: 4 }, before: [DEGRADED] });

      expect(markedProjects()).toEqual([PROJECT_ID.toString()]);
      // Read as the update writes them, with what the rollup reads of them.
      expect(readRows).toHaveBeenCalledTimes(1);
      expect(readRows.mock.calls[0]![1]).toEqual({
        _id: true,
        projectId: true,
        priority: true,
        isOperationalState: true,
        isOfflineState: true,
      });
    });

    it("making a status the operational one, or no longer the offline one, marks the sites of its project", async () => {
      await update({ data: { isOperationalState: true }, before: [DEGRADED] });
      await update({ data: { isOfflineState: false }, before: [OFFLINE] });

      expect(markedProjects()).toEqual([
        PROJECT_ID.toString(),
        PROJECT_ID.toString(),
      ]);
    });

    it("of a name or a color marks nothing, and reads no status", async () => {
      await update({
        data: { name: "Partial outage", color: "#ff0000" },
        before: [DEGRADED],
      });

      expect(readRows).not.toHaveBeenCalled();
      expect(markedProjects()).toEqual([]);
    });

    it("that writes the values a status already has marks nothing, as the settings form and Terraform send them on every save", async () => {
      await update({
        data: {
          name: "Offline",
          priority: 3,
          isOperationalState: false,
          isOfflineState: true,
        },
        before: [OFFLINE],
      });
      // A flag left unset reads as false to the rollup, as it does here.
      await update({
        data: { isOperationalState: null },
        before: [DEGRADED],
      });

      expect(markedProjects()).toEqual([]);
    });

    it("marks each project of the statuses it changed once, and none of a status it did not write", async () => {
      const elsewhere: MonitorStatus = status({
        id: ELSEWHERE_ID,
        projectId: OTHER_PROJECT_ID,
        priority: 2,
      });

      await update({
        data: { priority: 5 },
        before: [DEGRADED, OFFLINE, elsewhere],
      });

      expect(markSitesOfProjectsDue).toHaveBeenCalledTimes(1);
      expect([...new Set(markedProjects())].sort()).toEqual(
        [PROJECT_ID.toString(), OTHER_PROJECT_ID.toString()].sort(),
      );

      markSitesOfProjectsDue.mockClear();

      // The caller could not write the other project's status: the update left it as it was.
      await update({
        data: { priority: 5 },
        before: [DEGRADED, elsewhere],
        written: [DEGRADED],
      });

      expect(markedProjects()).toEqual([PROJECT_ID.toString()]);
    });
  });

  it("a status moved in its list marks the sites of its project", async () => {
    await hooks.onMoveInListSuccess({
      row: DEGRADED,
      changedRows: [
        { id: DEGRADED_ID.toString(), order: 3 },
        { id: OFFLINE_ID.toString(), order: 2 },
      ],
      props: { isRoot: true },
    });

    expect(markedProjects()).toEqual([PROJECT_ID.toString()]);
  });

  describe("a delete", () => {
    beforeEach(() => {
      jest
        .spyOn(StateOrderGuard, "beforeDelete")
        .mockResolvedValue(undefined as never);
      jest
        .spyOn(MonitorStatusService, "findRowsAndHoldDeleteToThem")
        .mockResolvedValue([DEGRADED] as never);
      // No status to repoint a deleted monitor to: nothing to repoint.
      jest.spyOn(MonitorStatusService, "findBy").mockResolvedValue([]);
      jest
        .spyOn(MonitorService, "repointDeletedMonitorsAwayFromStatuses")
        .mockResolvedValue(undefined as never);
    });

    async function remove(deletedIds: Array<ObjectID>): Promise<void> {
      const onDelete: OnDelete<MonitorStatus> = await hooks.onBeforeDelete({
        query: { _id: DEGRADED_ID.toString() },
        props: { isRoot: true },
      } as unknown as DeleteBy<MonitorStatus>);

      await hooks.onDeleteSuccess(onDelete, deletedIds);
    }

    it("of a status marks the sites of its project", async () => {
      await remove([DEGRADED_ID]);

      expect(markedProjects()).toEqual([PROJECT_ID.toString()]);
    });

    it("that removed nothing marks nothing", async () => {
      await remove([]);

      expect(markedProjects()).toEqual([]);
    });
  });
});

describe("NetworkSiteService.markSitesOfProjectsDue (#12649)", () => {
  const NOW: Date = new Date("2026-12-03T10:00:00.000Z");
  let query: jest.Mock;

  beforeEach(() => {
    query = jest.fn().mockResolvedValue([] as never);
    jest
      .spyOn(NetworkSiteService, "getRepository")
      .mockReturnValue({ manager: { query } } as never);
    jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(NOW);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  it("marks the sites of every project once, in one statement, due now", async () => {
    await NetworkSiteService.markSitesOfProjectsDue([
      PROJECT_ID,
      undefined,
      new ObjectID(PROJECT_ID.toString()),
      OTHER_PROJECT_ID,
      null,
    ]);

    expect(query).toHaveBeenCalledTimes(1);
    expect(query).toHaveBeenCalledWith(MARK_SITES_OF_PROJECTS_DUE_SQL, [
      [PROJECT_ID.toString(), OTHER_PROJECT_ID.toString()],
      NOW,
    ]);
  });

  it("sets nothing but when the live sites of the projects not yet due are due", () => {
    const sql: string = MARK_SITES_OF_PROJECTS_DUE_SQL.replace(/\s+/g, " ");

    expect(sql).toBe(
      'UPDATE "NetworkSite" SET "nextRollupDueAt" = $2 WHERE "projectId" = ANY($1::uuid[]) AND "deletedAt" IS NULL AND "nextRollupDueAt" > $2',
    );
  });

  it("sends no statement for no project", async () => {
    await NetworkSiteService.markSitesOfProjectsDue([]);
    await NetworkSiteService.markSitesOfProjectsDue([undefined, null]);

    expect(query).not.toHaveBeenCalled();
  });

  it("never fails the edit: a statement that fails is logged", async () => {
    query.mockRejectedValue(new Error("connection reset") as never);
    const error: jest.SpyInstance = jest
      .spyOn(logger, "error")
      .mockImplementation((() => {
        return undefined;
      }) as never);

    await expect(
      NetworkSiteService.markSitesOfProjectsDue([PROJECT_ID]),
    ).resolves.toBeUndefined();

    expect(error).toHaveBeenCalledTimes(1);
    expect(String(error.mock.calls[0]![0])).toContain(PROJECT_ID.toString());
    expect(String(error.mock.calls[0]![0])).toContain("connection reset");
  });
});
