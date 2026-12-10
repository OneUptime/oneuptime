import DatabaseService from "../../../Server/Services/DatabaseService";
import IncidentEpisodeService from "../../../Server/Services/IncidentEpisodeService";
import NetworkDeviceDiscoveryScanService from "../../../Server/Services/NetworkDeviceDiscoveryScanService";
import ModelPermission from "../../../Server/Types/Database/Permissions/Index";
import PublishedImages from "../../../Server/Utils/File/PublishedImages";
import IncidentEpisode from "../../../Models/DatabaseModels/IncidentEpisode";
import NetworkDeviceDiscoveryScan from "../../../Models/DatabaseModels/NetworkDeviceDiscoveryScan";
import ObjectID from "../../../Types/ObjectID";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { Mock } from "jest-mock";

/*
 * AN UPDATE THAT ASKS FOR THE WRITE'S `updatedAt` (UpdateOneBy.onUpdatedAt,
 * #13666).
 *
 * When a caller needs the database's own write timestamp — so entries filed
 * after post-update hooks finish still sort in the order Postgres committed
 * the writes — `UpdateOneBy.onUpdatedAt` asks DatabaseService to:
 *   - advance `"updatedAt"` monotonically to at least one millisecond past
 *     the row's previous `"updatedAt"` (truncated to milliseconds to match
 *     JavaScript's `Date`), via `MONOTONIC_UPDATED_AT_SQL`;
 *   - return `"updatedAt"` straight off the UPDATE (`RETURNING "updatedAt"`);
 *   - call `onUpdatedAt` with that `Date` for every row the write affected,
 *     and never for a write that affected nothing (e.g. a lost version CAS).
 *
 * Updates that do not pass `onUpdatedAt` stay completely unchanged.
 */

type UpdateCall = [
  Record<string, unknown>,
  Record<string, unknown>,
  { returning?: Array<string> }?,
];

function mockScanPersistence(data: {
  rowId: string;
  affected?: number;
  raw?: Array<Record<string, unknown>> | undefined;
}): Mock<(...args: UpdateCall) => Promise<unknown>> {
  const existing: NetworkDeviceDiscoveryScan = new NetworkDeviceDiscoveryScan();
  existing._id = data.rowId;

  jest
    .spyOn(NetworkDeviceDiscoveryScanService as any, "_findBy")
    .mockResolvedValue([existing] as never);

  const update: Mock<(...args: UpdateCall) => Promise<unknown>> = jest
    .fn<(...args: UpdateCall) => Promise<unknown>>()
    .mockResolvedValue({
      affected: data.affected ?? 1,
      ...(data.raw !== undefined ? { raw: data.raw } : {}),
    });

  jest
    .spyOn(NetworkDeviceDiscoveryScanService, "getRepository")
    .mockReturnValue({ update } as never);

  jest
    .spyOn(NetworkDeviceDiscoveryScanService, "updateColumnsByIdWithoutHooks")
    .mockResolvedValue(undefined as never);

  jest
    .spyOn(ModelPermission, "checkUpdatePermissionByModel")
    .mockResolvedValue(undefined as never);
  jest
    .spyOn(ModelPermission, "checkUpdateQueryPermissions")
    .mockImplementation(((
      _modelType: unknown,
      query: unknown,
    ): Promise<unknown> => {
      return Promise.resolve(query);
    }) as never);

  return update;
}

describe("DatabaseService update - UpdateOneBy.onUpdatedAt (#13666)", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("sets monotonic updatedAt SQL, requests RETURNING updatedAt, and delivers the Date", async () => {
    const rowId: string = ObjectID.generate().toString();
    const storedAt: Date = new Date("2026-12-10T10:00:00.124Z");
    const update: Mock<(...args: UpdateCall) => Promise<unknown>> =
      mockScanPersistence({
        rowId,
        affected: 1,
        raw: [{ updatedAt: storedAt }],
      });

    const received: Array<Date> = [];

    const written: number = await NetworkDeviceDiscoveryScanService.updateOneBy(
      {
        query: { _id: rowId, version: 2 } as never,
        data: { status: "In Progress" } as never,
        onUpdatedAt: (updatedAt: Date): void => {
          received.push(updatedAt);
        },
        props: { isRoot: true },
      },
    );

    expect(written).toBe(1);
    expect(update).toHaveBeenCalledTimes(1);

    const [criteria, values, options] = update.mock.calls[0]!;
    expect(criteria).toEqual({ _id: rowId, version: 2 });
    expect(typeof values["updatedAt"]).toBe("function");
    expect((values["updatedAt"] as () => string)()).toBe(
      DatabaseService.MONOTONIC_UPDATED_AT_SQL,
    );
    expect(options).toEqual({ returning: ["updatedAt"] });
    expect(received).toEqual([storedAt]);
  });

  test("parses an ISO timestamp string returned in raw", async () => {
    const rowId: string = ObjectID.generate().toString();
    const iso: string = "2026-12-10T10:00:00.500Z";
    mockScanPersistence({
      rowId,
      affected: 1,
      raw: [{ updatedAt: iso }],
    });

    const received: Array<Date> = [];

    await NetworkDeviceDiscoveryScanService.updateOneBy({
      query: { _id: rowId } as never,
      data: { status: "In Progress" } as never,
      onUpdatedAt: (updatedAt: Date): void => {
        received.push(updatedAt);
      },
      props: { isRoot: true },
    });

    expect(received).toHaveLength(1);
    expect(received[0]!.toISOString()).toBe(iso);
  });

  test("does not invoke onUpdatedAt when the write affected zero rows (e.g. lost version CAS)", async () => {
    const rowId: string = ObjectID.generate().toString();
    mockScanPersistence({
      rowId,
      affected: 0,
      raw: [],
    });

    const onUpdatedAt: Mock<(updatedAt: Date) => void> =
      jest.fn<(updatedAt: Date) => void>();

    const written: number = await NetworkDeviceDiscoveryScanService.updateOneBy(
      {
        query: { _id: rowId, version: 2 } as never,
        data: { status: "In Progress" } as never,
        onUpdatedAt: onUpdatedAt,
        props: { isRoot: true },
      },
    );

    expect(written).toBe(0);
    expect(onUpdatedAt).not.toHaveBeenCalled();
  });

  test("succeeds without calling onUpdatedAt when raw is omitted by a stubbed repository", async () => {
    const rowId: string = ObjectID.generate().toString();
    mockScanPersistence({
      rowId,
      affected: 1,
    });

    const onUpdatedAt: Mock<(updatedAt: Date) => void> =
      jest.fn<(updatedAt: Date) => void>();

    const written: number = await NetworkDeviceDiscoveryScanService.updateOneBy(
      {
        query: { _id: rowId } as never,
        data: { status: "In Progress" } as never,
        onUpdatedAt: onUpdatedAt,
        props: { isRoot: true },
      },
    );

    expect(written).toBe(1);
    expect(onUpdatedAt).not.toHaveBeenCalled();
  });

  test("updateOneById forwards onUpdatedAt and delivers the returned Date", async () => {
    const rowId: ObjectID = ObjectID.generate();
    const storedAt: Date = new Date("2026-12-10T10:00:01.000Z");
    const update: Mock<(...args: UpdateCall) => Promise<unknown>> =
      mockScanPersistence({
        rowId: rowId.toString(),
        affected: 1,
        raw: [{ updatedAt: storedAt }],
      });

    const received: Array<Date> = [];

    const written: number =
      await NetworkDeviceDiscoveryScanService.updateOneById({
        id: rowId,
        data: { status: "In Progress" } as never,
        onUpdatedAt: (updatedAt: Date): void => {
          received.push(updatedAt);
        },
        props: { isRoot: true },
      });

    expect(written).toBe(1);
    expect(update.mock.calls[0]![2]).toEqual({ returning: ["updatedAt"] });
    expect(received).toEqual([storedAt]);
  });

  test("omits monotonic updatedAt and RETURNING when onUpdatedAt is not passed", async () => {
    const rowId: string = ObjectID.generate().toString();
    const update: Mock<(...args: UpdateCall) => Promise<unknown>> =
      mockScanPersistence({
        rowId,
        affected: 1,
      });

    await NetworkDeviceDiscoveryScanService.updateOneBy({
      query: { _id: rowId } as never,
      data: { status: "In Progress" } as never,
      props: { isRoot: true },
    });

    expect(update).toHaveBeenCalledTimes(1);
    const [, values, options] = update.mock.calls[0]!;
    expect(values["updatedAt"]).toBeUndefined();
    expect(options).toBeUndefined();
  });

  test("combines RETURNING updatedAt with getRowWriteSql columns on IncidentEpisode", async () => {
    const episodeId: ObjectID = ObjectID.generate();
    const projectId: ObjectID = ObjectID.generate();
    const storedAt: Date = new Date("2026-12-10T10:00:02.000Z");

    const existing: IncidentEpisode = new IncidentEpisode();
    existing._id = episodeId.toString();
    existing.projectId = projectId;
    existing.isPrivate = false;
    existing.isVisibleOnStatusPage = false;

    jest
      .spyOn(IncidentEpisodeService as any, "_findBy")
      .mockResolvedValue([existing] as never);

    const update: Mock<(...args: UpdateCall) => Promise<unknown>> = jest
      .fn<(...args: UpdateCall) => Promise<unknown>>()
      .mockResolvedValue({
        affected: 1,
        raw: [{ isVisibleOnStatusPage: true, updatedAt: storedAt }],
      });

    jest
      .spyOn(IncidentEpisodeService, "getRepository")
      .mockReturnValue({ update } as never);
    jest
      .spyOn(IncidentEpisodeService as any, "onBeforeUpdate")
      .mockImplementation((async (updateBy: unknown) => {
        return { updateBy, carryForward: null };
      }) as never);
    jest
      .spyOn(IncidentEpisodeService as any, "onUpdateSuccess")
      .mockImplementation((async (onUpdate: unknown) => {
        return onUpdate;
      }) as never);
    jest
      .spyOn(IncidentEpisodeService as any, "triggerWorkflowAfterWrite")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(IncidentEpisodeService as any, "onTriggerRealtime")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(IncidentEpisodeService as any, "getWorkflowEventsOfRows")
      .mockResolvedValue(new Map() as never);
    jest
      .spyOn(PublishedImages, "afterUpdate")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(ModelPermission, "checkUpdateQueryPermissions")
      .mockImplementation(((
        _modelType: unknown,
        query: unknown,
      ): Promise<unknown> => {
        return Promise.resolve(query);
      }) as never);

    const received: Array<Date> = [];

    const written: number = await IncidentEpisodeService.updateOneBy({
      query: { _id: episodeId.toString() },
      data: { isVisibleOnStatusPage: true },
      onUpdatedAt: (updatedAt: Date): void => {
        received.push(updatedAt);
      },
      props: { isRoot: true },
    });

    expect(written).toBe(1);
    const [, values, options] = update.mock.calls[0]!;
    expect(typeof values["isVisibleOnStatusPage"]).toBe("function");
    expect(typeof values["updatedAt"]).toBe("function");
    expect(options?.returning).toEqual(
      expect.arrayContaining(["isVisibleOnStatusPage", "updatedAt"]),
    );
    expect(received).toEqual([storedAt]);
  });

  test("atomicAddToColumnsByIdAndGetValuesWithoutHooks keeps updatedAt monotonic only when requested", async () => {
    const episodeId: ObjectID = ObjectID.generate();
    const capturedSql: Array<string> = [];

    const query: Mock<
      (sql: string, params: Array<unknown>) => Promise<unknown>
    > = jest
      .fn<(sql: string, params: Array<unknown>) => Promise<unknown>>()
      .mockImplementation(async (sql: string): Promise<unknown> => {
        capturedSql.push(sql);
        return [{ incidentCount: 2 }];
      });

    jest.spyOn(IncidentEpisodeService, "getRepository").mockReturnValue({
      metadata: {
        tableName: "IncidentEpisode",
        primaryColumns: [{ databaseName: "_id" }],
        updateDateColumn: { databaseName: "updatedAt" },
        findColumnWithPropertyName: (name: string) => {
          return { databaseName: name, propertyName: name };
        },
      },
      manager: {
        query: query,
        connection: {
          driver: {
            preparePersistentValue: (value: unknown) => {
              return value;
            },
          },
        },
      },
    } as never);

    await IncidentEpisodeService.atomicAddToColumnsByIdAndGetValuesWithoutHooks(
      {
        id: episodeId,
        add: { incidentCount: 1 },
        keepUpdatedAtMonotonic: true,
      },
    );

    await IncidentEpisodeService.atomicAddToColumnsByIdAndGetValuesWithoutHooks(
      {
        id: episodeId,
        add: { incidentCount: 1 },
      },
    );

    expect(capturedSql).toHaveLength(2);
    expect(capturedSql[0]).toContain(
      '"updatedAt" = GREATEST(CURRENT_TIMESTAMP, COALESCE("updatedAt", CURRENT_TIMESTAMP))',
    );
    expect(capturedSql[1]).toContain('"updatedAt" = CURRENT_TIMESTAMP');
    expect(capturedSql[1]).not.toContain("GREATEST");
  });
});
