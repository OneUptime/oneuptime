import Incident from "../../../Models/DatabaseModels/Incident";
import IncidentPublicNote from "../../../Models/DatabaseModels/IncidentPublicNote";
import Label from "../../../Models/DatabaseModels/Label";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import NetworkDeviceDiscoveryScan from "../../../Models/DatabaseModels/NetworkDeviceDiscoveryScan";
import DatabaseService from "../../../Server/Services/DatabaseService";
import IncidentPublicNoteService from "../../../Server/Services/IncidentPublicNoteService";
import IncidentService from "../../../Server/Services/IncidentService";
import MonitorService from "../../../Server/Services/MonitorService";
import NetworkDeviceDiscoveryScanService from "../../../Server/Services/NetworkDeviceDiscoveryScanService";
import ModelPermission from "../../../Server/Types/Database/Permissions/Index";
import { OnUpdate } from "../../../Server/Types/Database/Hooks";
import UpdateBy from "../../../Server/Types/Database/UpdateBy";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import BadDataException from "../../../Types/Exception/BadDataException";
import NotAuthorizedException from "../../../Types/Exception/NotAuthorizedException";
import MonitorType from "../../../Types/Monitor/MonitorType";
import ObjectID from "../../../Types/ObjectID";
import { getJestSpyOn } from "../../Spy";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import { EntityManager, FindOperator } from "typeorm";

const PROJECT_ID: ObjectID = new ObjectID(
  "a1000000-0000-4000-8000-000000000001",
);

interface MockUpdateQueryBuilder {
  update: jest.Mock;
  set: jest.Mock;
  where: jest.Mock;
  andWhere: jest.Mock;
  returning: jest.Mock;
  execute: jest.Mock;
}

function createMockUpdateQueryBuilder(
  executeResult: unknown,
): MockUpdateQueryBuilder {
  const qb: MockUpdateQueryBuilder = {
    update: jest.fn(),
    set: jest.fn(),
    where: jest.fn(),
    andWhere: jest.fn(),
    returning: jest.fn(),
    execute: jest.fn().mockResolvedValue(executeResult),
  };

  qb.update.mockReturnValue(qb);
  qb.set.mockReturnValue(qb);
  qb.where.mockReturnValue(qb);
  qb.andWhere.mockReturnValue(qb);
  qb.returning.mockReturnValue(qb);

  return qb;
}

describe("DatabaseService set-based _updateBy, batched privacy, createMany, keyset streaming & MonitorService batching (#11748)", () => {
  beforeEach(() => {
    jest.restoreAllMocks();
    jest.clearAllMocks();
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  describe("set-based _updateBy fast path", () => {
    test("collapses multi-row scalar updates into one UPDATE ... WHERE _id = ANY(:ids) RETURNING _id and excludes rows missing from RETURNING", async () => {
      const id1: ObjectID = ObjectID.generate();
      const id2: ObjectID = ObjectID.generate();
      const id3: ObjectID = ObjectID.generate();

      const rows: Array<NetworkDeviceDiscoveryScan> = [id1, id2, id3].map(
        (id: ObjectID): NetworkDeviceDiscoveryScan => {
          const row: NetworkDeviceDiscoveryScan =
            new NetworkDeviceDiscoveryScan();
          row._id = id.toString();
          row.status = "Queued";
          return row;
        },
      );

      getJestSpyOn(
        NetworkDeviceDiscoveryScanService as unknown as { _findBy: unknown },
        "_findBy",
      ).mockResolvedValue(rows);
      getJestSpyOn(
        NetworkDeviceDiscoveryScanService,
        "updateColumnsByIdWithoutHooks",
      ).mockResolvedValue(undefined);
      getJestSpyOn(
        ModelPermission,
        "checkUpdatePermissionByModel",
      ).mockResolvedValue(undefined);
      getJestSpyOn(
        ModelPermission,
        "checkUpdateQueryPermissions",
      ).mockImplementation(async (_m: unknown, query: unknown) => {
        return query as never;
      });

      // Row 2 was concurrently deleted so Postgres RETURNING only hands back id1 and id3.
      const qb: MockUpdateQueryBuilder = createMockUpdateQueryBuilder({
        affected: 2,
        raw: [{ _id: id1.toString() }, { _id: id3.toString() }],
      });
      const updateMock: jest.Mock = jest.fn();
      const saveMock: jest.Mock = jest.fn();

      getJestSpyOn(
        NetworkDeviceDiscoveryScanService,
        "getRepository",
      ).mockReturnValue({
        createQueryBuilder: jest.fn().mockReturnValue(qb),
        update: updateMock,
        save: saveMock,
      } as never);

      const onUpdateSuccessSpy: jest.SpyInstance = getJestSpyOn(
        NetworkDeviceDiscoveryScanService as unknown as {
          onUpdateSuccess: unknown;
        },
        "onUpdateSuccess",
      );

      const affected: number = await NetworkDeviceDiscoveryScanService.updateBy(
        {
          query: { projectId: PROJECT_ID } as never,
          data: { status: "In Progress" } as never,
          limit: 100,
          skip: 0,
          props: { isRoot: true },
        },
      );

      expect(affected).toBe(2);
      expect(qb.execute).toHaveBeenCalledTimes(1);
      expect(updateMock).not.toHaveBeenCalled();
      expect(saveMock).not.toHaveBeenCalled();
      expect(qb.where).toHaveBeenCalledWith('"_id" = ANY(:ids)', {
        ids: [id1.toString(), id2.toString(), id3.toString()],
      });
      expect(qb.returning).toHaveBeenCalledWith(["_id"]);
      const setPayload: Record<string, unknown> = qb.set.mock
        .calls[0]![0] as Record<string, unknown>;
      expect(setPayload["status"]).toBe("In Progress");
      expect((setPayload["version"] as () => string)()).toBe('"version" + 1');

      const reportedIds: Array<ObjectID> = onUpdateSuccessSpy.mock
        .calls[0]![1] as Array<ObjectID>;
      expect(
        reportedIds.map((id: ObjectID): string => {
          return id.toString();
        }),
      ).toEqual([id1.toString(), id3.toString()]);
    });

    test("applies expectedVersion guard in the set-based UPDATE when query names version", async () => {
      const id1: ObjectID = ObjectID.generate();
      const id2: ObjectID = ObjectID.generate();

      const rows: Array<NetworkDeviceDiscoveryScan> = [id1, id2].map(
        (id: ObjectID): NetworkDeviceDiscoveryScan => {
          const row: NetworkDeviceDiscoveryScan =
            new NetworkDeviceDiscoveryScan();
          row._id = id.toString();
          return row;
        },
      );

      getJestSpyOn(
        NetworkDeviceDiscoveryScanService as unknown as { _findBy: unknown },
        "_findBy",
      ).mockResolvedValue(rows);
      getJestSpyOn(
        NetworkDeviceDiscoveryScanService,
        "updateColumnsByIdWithoutHooks",
      ).mockResolvedValue(undefined);
      getJestSpyOn(
        ModelPermission,
        "checkUpdatePermissionByModel",
      ).mockResolvedValue(undefined);
      getJestSpyOn(
        ModelPermission,
        "checkUpdateQueryPermissions",
      ).mockImplementation(async (_m: unknown, query: unknown) => {
        return query as never;
      });

      const qb: MockUpdateQueryBuilder = createMockUpdateQueryBuilder({
        affected: 2,
        raw: [{ _id: id1.toString() }, { _id: id2.toString() }],
      });
      getJestSpyOn(
        NetworkDeviceDiscoveryScanService,
        "getRepository",
      ).mockReturnValue({
        createQueryBuilder: jest.fn().mockReturnValue(qb),
        update: jest.fn(),
        save: jest.fn(),
      } as never);

      await NetworkDeviceDiscoveryScanService.updateBy({
        query: { projectId: PROJECT_ID, version: 7 } as never,
        data: { status: "In Progress" } as never,
        limit: 100,
        skip: 0,
        props: { isRoot: true },
      });

      expect(qb.andWhere).toHaveBeenCalledWith('"version" = :version', {
        version: 7,
      });
    });

    test("falls back to per-row save() when updating EntityArray relation columns", async () => {
      const id1: ObjectID = ObjectID.generate();
      const id2: ObjectID = ObjectID.generate();

      const rows: Array<Monitor> = [id1, id2].map((id: ObjectID): Monitor => {
        const m: Monitor = new Monitor();
        m._id = id.toString();
        m.projectId = PROJECT_ID;
        return m;
      });

      getJestSpyOn(
        MonitorService as unknown as { _findBy: unknown },
        "_findBy",
      ).mockResolvedValue(rows);
      getJestSpyOn(
        ModelPermission,
        "checkUpdatePermissionByModel",
      ).mockResolvedValue(undefined);
      getJestSpyOn(
        ModelPermission,
        "checkUpdateQueryPermissions",
      ).mockImplementation(async (_m: unknown, query: unknown) => {
        return query as never;
      });

      const createQbMock: jest.Mock = jest.fn();
      const saveMock: jest.Mock = jest.fn().mockResolvedValue({});
      getJestSpyOn(MonitorService, "getRepository").mockReturnValue({
        createQueryBuilder: createQbMock,
        save: saveMock,
        update: jest.fn(),
      } as never);
      getJestSpyOn(MonitorService, "onTriggerWorkflow").mockResolvedValue(
        undefined,
      );
      getJestSpyOn(MonitorService, "onTriggerRealtime").mockResolvedValue(
        undefined,
      );

      const label: Label = new Label(ObjectID.generate());
      await MonitorService.updateBy({
        query: { projectId: PROJECT_ID } as never,
        data: { labels: [label] } as never,
        limit: 10,
        skip: 0,
        props: { isRoot: true, ignoreHooks: true },
      });

      expect(createQbMock).not.toHaveBeenCalled();
      expect(saveMock).toHaveBeenCalledTimes(2);
    });
  });

  describe("batched getPrivateRecordIds", () => {
    test("checks multiple self-private records (Incident) in one batched _findBy query", async () => {
      const privId: ObjectID = ObjectID.generate();
      const pubId: ObjectID = ObjectID.generate();

      const privRow: Incident = new Incident();
      privRow._id = privId.toString();
      privRow.isPrivate = true;

      const pubRow: Incident = new Incident();
      pubRow._id = pubId.toString();
      pubRow.isPrivate = false;

      const findBySpy: jest.SpyInstance = getJestSpyOn(
        IncidentService as unknown as { _findBy: unknown },
        "_findBy",
      ).mockResolvedValue([privRow, pubRow]);

      const result: Set<string> = await IncidentService.getPrivateRecordIds([
        privId,
        pubId,
        privId,
      ]);

      expect(findBySpy).toHaveBeenCalledTimes(1);
      expect(result.has(privId.toString().toLowerCase())).toBe(true);
      expect(result.has(pubId.toString().toLowerCase())).toBe(false);
    });

    test("checks multiple child records (IncidentPublicNote) against parent Incident table in one child query and one parent query", async () => {
      const note1Id: ObjectID = ObjectID.generate();
      const note2Id: ObjectID = ObjectID.generate();
      const privIncidentId: ObjectID = ObjectID.generate();
      const pubIncidentId: ObjectID = ObjectID.generate();

      const note1: IncidentPublicNote = new IncidentPublicNote();
      note1._id = note1Id.toString();
      note1.incidentId = privIncidentId;

      const note2: IncidentPublicNote = new IncidentPublicNote();
      note2._id = note2Id.toString();
      note2.incidentId = pubIncidentId;

      const childFindSpy: jest.SpyInstance = getJestSpyOn(
        IncidentPublicNoteService as unknown as { _findBy: unknown },
        "_findBy",
      ).mockResolvedValue([note1, note2]);

      const parentFindSpy: jest.Mock = jest
        .fn()
        .mockResolvedValue([{ _id: privIncidentId.toString() }]);
      getJestSpyOn(DatabaseService, "getParentReader").mockReturnValue({
        findBy: parentFindSpy,
      } as never);

      const result: Set<string> =
        await IncidentPublicNoteService.getPrivateRecordIds([note1Id, note2Id]);

      expect(childFindSpy).toHaveBeenCalledTimes(1);
      expect(parentFindSpy).toHaveBeenCalledTimes(1);
      expect(result.has(note1Id.toString().toLowerCase())).toBe(true);
      expect(result.has(note2Id.toString().toLowerCase())).toBe(false);
    });
  });

  describe("DatabaseService.createMany", () => {
    test("rejects non-root callers", async () => {
      const item: Label = new Label();
      item.name = "prod";

      await expect(
        NetworkDeviceDiscoveryScanService.createMany({
          items: [item as unknown as NetworkDeviceDiscoveryScan],
          props: { isRoot: false },
        }),
      ).rejects.toBeInstanceOf(NotAuthorizedException);
    });

    test("returns empty array without hitting repository for empty input", async () => {
      const repoSpy: jest.SpyInstance = getJestSpyOn(
        NetworkDeviceDiscoveryScanService,
        "getRepository",
      );

      const created: Array<NetworkDeviceDiscoveryScan> =
        await NetworkDeviceDiscoveryScanService.createMany({
          items: [],
          props: { isRoot: true },
        });

      expect(created).toEqual([]);
      expect(repoSpy).not.toHaveBeenCalled();
    });

    test("inserts rows in multi-row QueryBuilder chunks and populates _id and tenant", async () => {
      const valuesMock: jest.Mock = jest.fn();
      const executeMock: jest.Mock = jest.fn().mockResolvedValue({});
      const qb: {
        insert: jest.Mock;
        into: jest.Mock;
        values: jest.Mock;
        execute: jest.Mock;
      } = {
        insert: jest.fn(),
        into: jest.fn(),
        values: valuesMock,
        execute: executeMock,
      };
      qb.insert.mockReturnValue(qb);
      qb.into.mockReturnValue(qb);
      qb.values.mockReturnValue(qb);

      getJestSpyOn(
        NetworkDeviceDiscoveryScanService,
        "getRepository",
      ).mockReturnValue({
        createQueryBuilder: jest.fn().mockReturnValue(qb),
      } as never);
      getJestSpyOn(
        NetworkDeviceDiscoveryScanService,
        "checkRequiredFields",
      ).mockImplementation((item: NetworkDeviceDiscoveryScan) => {
        return item;
      });

      const items: Array<NetworkDeviceDiscoveryScan> = [1, 2, 3, 4, 5].map(
        (n: number): NetworkDeviceDiscoveryScan => {
          const scan: NetworkDeviceDiscoveryScan =
            new NetworkDeviceDiscoveryScan();
          scan.status = `Queued-${n}`;
          return scan;
        },
      );

      const created: Array<NetworkDeviceDiscoveryScan> =
        await NetworkDeviceDiscoveryScanService.createMany({
          items,
          props: { isRoot: true, tenantId: PROJECT_ID },
          chunkSize: 2,
        });

      expect(created).toHaveLength(5);
      // 5 items with chunkSize 2 -> 3 multi-row INSERTs (2, 2, 1)
      expect(executeMock).toHaveBeenCalledTimes(3);
      expect((valuesMock.mock.calls[0]![0] as Array<unknown>).length).toBe(2);
      expect((valuesMock.mock.calls[1]![0] as Array<unknown>).length).toBe(2);
      expect((valuesMock.mock.calls[2]![0] as Array<unknown>).length).toBe(1);
      for (const row of created) {
        expect(row._id).toBeTruthy();
        expect(row.projectId?.toString()).toBe(PROJECT_ID.toString());
      }
    });

    /*
     * A check made under a lock and the INSERT it decides commit together
     * (#12373: usage staging reads what a day has and writes the rest under
     * the project's staging lock), so the INSERT runs on the transaction's
     * connection - not on another of the pool's, outside the lock.
     */
    test("inserts in the caller's transaction when handed its manager, and never on the pool", async () => {
      const executeMock: jest.Mock = jest.fn().mockResolvedValue({});
      const qb: {
        insert: jest.Mock;
        into: jest.Mock;
        values: jest.Mock;
        execute: jest.Mock;
      } = {
        insert: jest.fn(),
        into: jest.fn(),
        values: jest.fn(),
        execute: executeMock,
      };
      qb.insert.mockReturnValue(qb);
      qb.into.mockReturnValue(qb);
      qb.values.mockReturnValue(qb);

      const poolRepository: jest.SpyInstance = getJestSpyOn(
        NetworkDeviceDiscoveryScanService,
        "getRepository",
      );
      const transactionRepository: { createQueryBuilder: jest.Mock } = {
        createQueryBuilder: jest.fn().mockReturnValue(qb),
      };
      const manager: { getRepository: jest.Mock } = {
        getRepository: jest.fn().mockReturnValue(transactionRepository),
      };
      getJestSpyOn(
        NetworkDeviceDiscoveryScanService,
        "checkRequiredFields",
      ).mockImplementation((item: NetworkDeviceDiscoveryScan) => {
        return item;
      });

      const items: Array<NetworkDeviceDiscoveryScan> = [1, 2, 3].map(
        (n: number): NetworkDeviceDiscoveryScan => {
          const scan: NetworkDeviceDiscoveryScan =
            new NetworkDeviceDiscoveryScan();
          scan.status = `Queued-${n}`;
          return scan;
        },
      );

      const created: Array<NetworkDeviceDiscoveryScan> =
        await NetworkDeviceDiscoveryScanService.createMany({
          items,
          props: { isRoot: true, tenantId: PROJECT_ID },
          chunkSize: 2,
          manager: manager as unknown as EntityManager,
        });

      expect(created).toHaveLength(3);
      expect(manager.getRepository).toHaveBeenCalledWith(
        "NetworkDeviceDiscoveryScan",
      );
      // Both chunks, on the transaction's repository.
      expect(transactionRepository.createQueryBuilder).toHaveBeenCalledTimes(2);
      expect(executeMock).toHaveBeenCalledTimes(2);
      expect(poolRepository).not.toHaveBeenCalled();
    });

    test("rejects items with EntityArray relations", async () => {
      const monitor: Monitor = new Monitor();
      monitor.labels = [new Label(ObjectID.generate())];

      await expect(
        MonitorService.createMany({
          items: [monitor],
          props: { isRoot: true },
        }),
      ).rejects.toBeInstanceOf(BadDataException);
    });
  });

  describe("DatabaseService.forEachBatchByKeyset", () => {
    test("streams batches with skip: 0, _id ASC sort, and advancing _id > lastId cursor", async () => {
      const id1: string = "00000000-0000-4000-8000-000000000001";
      const id2: string = "00000000-0000-4000-8000-000000000002";
      const id3: string = "00000000-0000-4000-8000-000000000003";

      const makeScan: (id: string) => NetworkDeviceDiscoveryScan = (
        id: string,
      ): NetworkDeviceDiscoveryScan => {
        const s: NetworkDeviceDiscoveryScan = new NetworkDeviceDiscoveryScan();
        s._id = id;
        return s;
      };

      const findBySpy: jest.SpyInstance = getJestSpyOn(
        NetworkDeviceDiscoveryScanService,
        "findBy",
      )
        .mockResolvedValueOnce([makeScan(id1), makeScan(id2)])
        .mockResolvedValueOnce([makeScan(id3)]);

      const seen: Array<string> = [];
      const total: number =
        await NetworkDeviceDiscoveryScanService.forEachBatchByKeyset({
          query: { projectId: PROJECT_ID } as never,
          select: { status: true } as never,
          props: { isRoot: true },
          batchSize: 2,
          onBatch: (batch: Array<NetworkDeviceDiscoveryScan>): void => {
            for (const row of batch) {
              seen.push(row._id!);
            }
          },
        });

      expect(total).toBe(3);
      expect(seen).toEqual([id1, id2, id3]);
      expect(findBySpy).toHaveBeenCalledTimes(2);

      const firstCall: Record<string, unknown> = findBySpy.mock
        .calls[0]![0] as Record<string, unknown>;
      expect(firstCall["skip"]).toBe(0);
      expect(firstCall["limit"]).toBe(2);
      expect(firstCall["sort"]).toEqual({ _id: SortOrder.Ascending });
      expect((firstCall["select"] as Record<string, unknown>)["_id"]).toBe(
        true,
      );
      expect(
        (firstCall["query"] as Record<string, unknown>)["_id"],
      ).toBeUndefined();

      const secondCall: Record<string, unknown> = findBySpy.mock
        .calls[1]![0] as Record<string, unknown>;
      expect(secondCall["skip"]).toBe(0);
      const cursorOp: FindOperator<unknown> = (
        secondCall["query"] as Record<string, unknown>
      )["_id"] as FindOperator<unknown>;
      expect(cursorOp).toBeInstanceOf(FindOperator);
      expect(
        Object.values(
          (
            cursorOp as unknown as {
              objectLiteralParameters?: Record<string, unknown>;
            }
          ).objectLiteralParameters || {},
        ),
      ).toContain(id2);
    });

    test("stops early when onBatch returns false", async () => {
      const id1: string = "00000000-0000-4000-8000-000000000001";
      const id2: string = "00000000-0000-4000-8000-000000000002";

      const makeScan: (id: string) => NetworkDeviceDiscoveryScan = (
        id: string,
      ): NetworkDeviceDiscoveryScan => {
        const s: NetworkDeviceDiscoveryScan = new NetworkDeviceDiscoveryScan();
        s._id = id;
        return s;
      };

      const findBySpy: jest.SpyInstance = getJestSpyOn(
        NetworkDeviceDiscoveryScanService,
        "findBy",
      ).mockResolvedValue([makeScan(id1), makeScan(id2)]);

      const total: number =
        await NetworkDeviceDiscoveryScanService.forEachBatchByKeyset({
          query: {} as never,
          props: { isRoot: true },
          batchSize: 2,
          onBatch: (): boolean => {
            return false;
          },
        });

      expect(total).toBe(2);
      expect(findBySpy).toHaveBeenCalledTimes(1);
    });
  });

  describe("MonitorService.onUpdateSuccess batched lookup", () => {
    test("fetches multiple updated monitors in one findBy instead of N findOneById calls", async () => {
      const m1Id: ObjectID = ObjectID.generate();
      const m2Id: ObjectID = ObjectID.generate();

      const m1: Monitor = new Monitor(m1Id);
      m1.projectId = PROJECT_ID;
      m1.name = "API";
      m1.monitorType = MonitorType.API;

      const m2: Monitor = new Monitor(m2Id);
      m2.projectId = PROJECT_ID;
      m2.name = "Web";
      m2.monitorType = MonitorType.Website;

      const findOneByIdSpy: jest.SpyInstance = getJestSpyOn(
        MonitorService,
        "findOneById",
      );
      const findBySpy: jest.SpyInstance = getJestSpyOn(
        MonitorService,
        "findBy",
      ).mockResolvedValue([m1, m2]);
      getJestSpyOn(
        MonitorService,
        "getMonitorLinkInDashboard",
      ).mockResolvedValue({
        toString: (): string => {
          return "https://example.com/monitor";
        },
      } as never);

      const onUpdate: OnUpdate<Monitor> = {
        updateBy: {
          query: {},
          data: {},
          props: { isRoot: true },
          skip: 0,
          limit: 10,
        } as unknown as UpdateBy<Monitor>,
        carryForward: {},
      };

      await (
        MonitorService as unknown as {
          onUpdateSuccess: (
            onUpdate: OnUpdate<Monitor>,
            ids: Array<ObjectID>,
          ) => Promise<OnUpdate<Monitor>>;
        }
      ).onUpdateSuccess(onUpdate, [m1Id, m2Id]);

      expect(findOneByIdSpy).not.toHaveBeenCalled();
      expect(findBySpy).toHaveBeenCalledTimes(1);
    });
  });
});
