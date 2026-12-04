import DataStoreService, {
  PROBE_STORE_DUE_COLUMNS,
  PROBE_STORE_DUE_COLUMN_FEATURES,
} from "../../../Server/Services/DataStoreService";
import { Service as NetworkDeviceServiceType } from "../../../Server/Services/NetworkDeviceService";
import OpenStackCloudService from "../../../Server/Services/OpenStackCloudService";
import StorageArrayConnectionService from "../../../Server/Services/StorageArrayConnectionService";
import VMwareVCenterService from "../../../Server/Services/VMwareVCenterService";
import XcpNgConnectionService from "../../../Server/Services/XcpNgConnectionService";
import ResourceAiAccessSettings from "../../../Server/Utils/AI/ResourceAccess/ResourceAiAccessSettings";
import logger from "../../../Server/Utils/Logger";
import {
  getMakeDueNowStatement,
  readMadeDueProbeIds,
} from "../../../Server/Utils/Probe/ClaimSetAside";
import ProbePendingWorkHints from "../../../Server/Utils/Probe/ProbePendingWorkHints";
import ObjectID from "../../../Types/ObjectID";
import { ProbePendingWorkFeature } from "../../../Types/Probe/ProbePendingWork";
import {
  CapturedStatement,
  captureClaimQueries,
} from "../TestingUtils/PastDueMonitoringClaimSql";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock, SpyInstance } from "jest-mock";
import { FindOperator } from "typeorm";

/*
 * WORK AN EDIT MADE DUE IS MARKED PENDING FOR ITS PROBE (OneUptime issue
 * #12511).
 *
 * Creates mark their feature pending for the probe they name (#12300), so
 * an idle probe hears of the work within seconds. An edit can make work due
 * too: a vCenter, XCP-ng connection, storage array or OpenStack cloud moved
 * to another probe or given new settings is collected again at once
 * (afterWrite sets nextCollectionAt to now), a device given a probe, an
 * address, or polling again is due at once (makeDueNow), and a data store
 * added, or whose scan was turned on, is due for it (DataStoreService
 * .makeDueNow). The probe it is on may hold no hint of it at all - one it was
 * moved to - or a due time from before the edit, and waited for its
 * five-minute fallback poll. Each such write now marks the probe the row
 * is on after it, once per probe, for the feature.
 */

const flushPromises: () => Promise<void> = async (): Promise<void> => {
  for (let index: number = 0; index < 5; index++) {
    await Promise.resolve();
  }
};

function silenceLogs(): void {
  for (const level of ["debug", "info", "warn", "error"] as const) {
    jest.spyOn(logger, level).mockImplementation(() => {
      return undefined as never;
    });
  }
}

type ChangesKey =
  | "vmwareConnectionChanges"
  | "xcpNgConnectionChanges"
  | "storageArrayConnectionChanges"
  | "openStackConnectionChanges";

type IdKey =
  | "vmwareVCenterId"
  | "xcpNgConnectionId"
  | "storageArrayConnectionId"
  | "openStackCloudId";

interface ConnectionPath {
  what: string;
  service: unknown;
  changesKey: ChangesKey;
  idKey: IdKey;
  features: Array<ProbePendingWorkFeature>;
  // Whether the connection can be switched to an agent, which no probe collects for.
  hasAgent: boolean;
  // The update feed it writes on its own, kept out of the way.
  feedWriter?: string | undefined;
}

const CONNECTION_PATHS: Array<ConnectionPath> = [
  {
    what: "a vCenter",
    service: VMwareVCenterService,
    changesKey: "vmwareConnectionChanges",
    idKey: "vmwareVCenterId",
    features: [ProbePendingWorkFeature.VMware],
    hasAgent: true,
    feedWriter: "writeVMwareVCenterUpdatedFeed",
  },
  {
    what: "an XCP-ng connection",
    service: XcpNgConnectionService,
    changesKey: "xcpNgConnectionChanges",
    idKey: "xcpNgConnectionId",
    features: [ProbePendingWorkFeature.XcpNg],
    hasAgent: false,
  },
  {
    what: "a storage array",
    service: StorageArrayConnectionService,
    changesKey: "storageArrayConnectionChanges",
    idKey: "storageArrayConnectionId",
    features: [ProbePendingWorkFeature.StorageArray],
    hasAgent: false,
  },
  {
    // Its checks that name no probe of their own are run by the cloud's.
    what: "an OpenStack cloud",
    service: OpenStackCloudService,
    changesKey: "openStackConnectionChanges",
    idKey: "openStackCloudId",
    features: [
      ProbePendingWorkFeature.OpenStackWork,
      ProbePendingWorkFeature.OpenStackChecks,
    ],
    hasAgent: true,
    feedWriter: "writeOpenStackCloudUpdatedFeed",
  },
];

type UpdateSuccessHook = (
  onUpdate: unknown,
  updatedItemIds: Array<ObjectID>,
) => Promise<unknown>;

function onUpdateSuccessOf(service: unknown): UpdateSuccessHook {
  const hook: UpdateSuccessHook = (
    service as { onUpdateSuccess: UpdateSuccessHook }
  ).onUpdateSuccess;

  return hook.bind(service);
}

// The ids a findBy was asked for, as QueryHelper.any bound them.
function idsReadBy(findBy: Mock): Array<string> {
  expect(findBy).toHaveBeenCalledTimes(1);
  const query: { _id: FindOperator<unknown> } = (
    findBy.mock.calls[0]![0] as { query: { _id: FindOperator<unknown> } }
  ).query;
  const parameters: Array<unknown> = Object.values(
    query._id.objectLiteralParameters || {},
  );
  expect(parameters).toHaveLength(1);

  return [...(parameters[0] as Array<string>)].sort();
}

function sortedStrings(ids: Array<ObjectID>): Array<string> {
  return ids
    .map((id: ObjectID): string => {
      return id.toString();
    })
    .sort();
}

describe("Work an edit made due is marked pending for its probe (#12511)", () => {
  let markSpy: SpyInstance<
    typeof ProbePendingWorkHints.markPendingWithoutWaiting
  >;

  beforeEach(() => {
    silenceLogs();
    markSpy = jest
      .spyOn(ProbePendingWorkHints, "markPendingWithoutWaiting")
      .mockImplementation(() => {});
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  // The marks made, as "probe feature", in the order made.
  function marks(): Array<string> {
    return markSpy.mock.calls.map(
      (
        call: Parameters<
          typeof ProbePendingWorkHints.markPendingWithoutWaiting
        >,
      ) => {
        return `${String(call[0])} ${call[1]}`;
      },
    );
  }

  describe("ProbePendingWorkHints.markProbesPending", () => {
    test("marks each probe read once, for each feature, and skips rows on none", async () => {
      const first: ObjectID = ObjectID.generate();
      const second: ObjectID = ObjectID.generate();

      await ProbePendingWorkHints.markProbesPending({
        features: [
          ProbePendingWorkFeature.OpenStackWork,
          ProbePendingWorkFeature.OpenStackChecks,
        ],
        readProbeIds: async (): Promise<
          Array<ObjectID | string | null | undefined>
        > => {
          return [first, undefined, second.toString(), null, first, "", second];
        },
      });

      expect(marks()).toEqual([
        `${first.toString()} ${ProbePendingWorkFeature.OpenStackWork}`,
        `${first.toString()} ${ProbePendingWorkFeature.OpenStackChecks}`,
        `${second.toString()} ${ProbePendingWorkFeature.OpenStackWork}`,
        `${second.toString()} ${ProbePendingWorkFeature.OpenStackChecks}`,
      ]);
    });

    test("a read that fails marks nothing, and nothing is thrown", async () => {
      await expect(
        ProbePendingWorkHints.markProbesPending({
          features: [ProbePendingWorkFeature.VMware],
          readProbeIds: async (): Promise<Array<ObjectID>> => {
            throw new Error("the database is not there");
          },
        }),
      ).resolves.toBeUndefined();

      expect(markSpy).not.toHaveBeenCalled();
    });

    test("no feature to mark: nothing is read", async () => {
      const read: Mock<() => Promise<Array<ObjectID>>> = jest.fn(
        async (): Promise<Array<ObjectID>> => {
          return [ObjectID.generate()];
        },
      );

      await ProbePendingWorkHints.markProbesPending({
        features: [],
        readProbeIds: read,
      });

      expect(read).not.toHaveBeenCalled();
      expect(markSpy).not.toHaveBeenCalled();
    });
  });

  describe.each(CONNECTION_PATHS)("$what", (path: ConnectionPath) => {
    let findBy: Mock;
    let afterConnectionWrites: Mock;

    beforeEach(() => {
      findBy = jest.fn();
      jest
        .spyOn(
          path.service as { findBy: (...args: Array<unknown>) => unknown },
          "findBy",
        )
        .mockImplementation(findBy as never);
      afterConnectionWrites = jest.fn(async (): Promise<void> => {});
      jest
        .spyOn(
          path.service as {
            afterConnectionWrites: (...args: Array<unknown>) => unknown;
          },
          "afterConnectionWrites",
        )
        .mockImplementation(afterConnectionWrites as never);

      if (path.feedWriter) {
        jest
          .spyOn(
            path.service as Record<string, () => Promise<void>>,
            path.feedWriter,
          )
          .mockResolvedValue(undefined as never);
      }

      jest
        .spyOn(ResourceAiAccessSettings, "afterUpdate")
        .mockResolvedValue(undefined as never);
    });

    function change(
      id: ObjectID,
      isConnectionChanged: boolean,
      isSwitchedToAgent: boolean = false,
    ): Record<string, unknown> {
      return {
        [path.idKey]: id,
        projectId: null,
        isConnectionChanged: isConnectionChanged,
        isCredentialChanged: false,
        ...(path.hasAgent ? { isSwitchedToAgent: isSwitchedToAgent } : {}),
      };
    }

    async function update(data: {
      changes: Array<Record<string, unknown>> | null;
      updatedItemIds: Array<ObjectID>;
    }): Promise<unknown> {
      return await onUpdateSuccessOf(path.service)(
        {
          updateBy: {
            query: {},
            data: { name: "renamed" },
            props: { isRoot: true },
          },
          carryForward: data.changes
            ? { [path.changesKey]: data.changes }
            : null,
        },
        data.updatedItemIds,
      );
    }

    test("a write that made connections due marks the probe each is on after it, once per probe", async () => {
      const moved: ObjectID = ObjectID.generate();
      const reCredentialed: ObjectID = ObjectID.generate();
      const renamed: ObjectID = ObjectID.generate();
      const notUpdated: ObjectID = ObjectID.generate();
      const newProbe: ObjectID = ObjectID.generate();
      const otherProbe: ObjectID = ObjectID.generate();

      findBy.mockImplementation((async (): Promise<
        Array<{ collectionProbeId?: ObjectID | undefined }>
      > => {
        return [
          { collectionProbeId: newProbe },
          { collectionProbeId: otherProbe },
          { collectionProbeId: newProbe },
          { collectionProbeId: undefined },
        ];
      }) as never);

      await update({
        changes: [
          change(moved, true),
          change(reCredentialed, true),
          change(renamed, false),
          // A change the update did not write: its row matched no longer.
          change(notUpdated, true),
        ],
        updatedItemIds: [moved, reCredentialed, renamed],
      });

      // The server's columns are written first, as before.
      expect(afterConnectionWrites).toHaveBeenCalledTimes(1);

      // The probes are read after the write, of the rows it made due only.
      expect(idsReadBy(findBy)).toEqual(sortedStrings([moved, reCredentialed]));
      const read: {
        select: unknown;
        limit: number;
        skip: number;
        props: { isRoot?: boolean };
      } = findBy.mock.calls[0]![0] as {
        select: unknown;
        limit: number;
        skip: number;
        props: { isRoot?: boolean };
      };
      expect(read.select).toEqual({ collectionProbeId: true });
      expect(read.limit).toBe(2);
      expect(read.skip).toBe(0);
      expect(read.props.isRoot).toBe(true);
      expect(findBy.mock.invocationCallOrder[0]!).toBeGreaterThan(
        afterConnectionWrites.mock.invocationCallOrder[0]!,
      );

      const expected: Array<string> = [];
      for (const probe of [newProbe, otherProbe]) {
        for (const feature of path.features) {
          expected.push(`${probe.toString()} ${feature}`);
        }
      }
      expect(marks()).toEqual(expected);
    });

    test("a write that changed no connection setting reads nothing and marks nothing", async () => {
      const renamed: ObjectID = ObjectID.generate();

      await update({
        changes: [change(renamed, false)],
        updatedItemIds: [renamed],
      });
      await update({ changes: null, updatedItemIds: [renamed] });
      // Made due, but the update wrote no row of it.
      await update({
        changes: [change(ObjectID.generate(), true)],
        updatedItemIds: [renamed],
      });

      expect(findBy).not.toHaveBeenCalled();
      expect(markSpy).not.toHaveBeenCalled();
    });

    if (path.hasAgent) {
      test("a switch to the agent marks nothing: no probe collects it now", async () => {
        const switched: ObjectID = ObjectID.generate();

        await update({
          changes: [change(switched, true, true)],
          updatedItemIds: [switched],
        });

        expect(findBy).not.toHaveBeenCalled();
        expect(markSpy).not.toHaveBeenCalled();
      });
    }

    test("a read of the probes that fails marks nothing, and does not fail the update", async () => {
      const moved: ObjectID = ObjectID.generate();
      findBy.mockImplementation((async (): Promise<never> => {
        throw new Error("the database is not there");
      }) as never);

      await expect(
        update({ changes: [change(moved, true)], updatedItemIds: [moved] }),
      ).resolves.toBeDefined();

      expect(findBy).toHaveBeenCalledTimes(1);
      expect(markSpy).not.toHaveBeenCalled();
    });
  });

  describe("a device", () => {
    test("made due by a write that may make it pollable: each probe the devices are on is marked, from the one statement that made them due", async () => {
      const service: NetworkDeviceServiceType = new NetworkDeviceServiceType();
      const first: ObjectID = ObjectID.generate();
      const second: ObjectID = ObjectID.generate();
      const statements: Array<CapturedStatement> = captureClaimQueries(
        service,
        [
          { id: first.toString() },
          { id: second.toString() },
          { id: "not-a-probe" },
        ],
      );

      await (
        service as unknown as {
          makeDueNow: (ids: Array<ObjectID>) => Promise<void>;
        }
      ).makeDueNow([ObjectID.generate(), ObjectID.generate()]);

      expect(statements).toHaveLength(1);
      const sql: string = statements[0]!.sql.replace(/\s+/g, " ").trim();
      expect(sql).toContain('RETURNING "probeId"');
      expect(sql).toContain(
        'SELECT DISTINCT "probeId"::text AS "id" FROM "madeDue" WHERE "probeId" IS NOT NULL',
      );

      expect(marks()).toEqual([
        `${first.toString()} ${ProbePendingWorkFeature.NetworkDevices}`,
        `${second.toString()} ${ProbePendingWorkFeature.NetworkDevices}`,
      ]);
    });

    test("devices on no probe: nothing is marked", async () => {
      const service: NetworkDeviceServiceType = new NetworkDeviceServiceType();
      captureClaimQueries(service, []);

      await (
        service as unknown as {
          makeDueNow: (ids: Array<ObjectID>) => Promise<void>;
        }
      ).makeDueNow([ObjectID.generate()]);

      expect(markSpy).not.toHaveBeenCalled();
    });

    test("moved from a bound monitor back to its probe: polling is turned on and due now, and its probe is marked", async () => {
      const service: NetworkDeviceServiceType = new NetworkDeviceServiceType();
      const deviceId: ObjectID = ObjectID.generate();
      const probeId: ObjectID = ObjectID.generate();

      const writes: Array<unknown> = [];
      jest
        .spyOn(service, "updateColumnsByIdWithoutHooks")
        .mockImplementation((async (data: unknown): Promise<void> => {
          writes.push(data);
        }) as never);
      const findProbeIds: Mock = jest.fn(async (): Promise<Array<ObjectID>> => {
        return [probeId];
      });
      jest
        .spyOn(
          service as unknown as {
            findProbeIdsOfDevices: (
              ids: Array<ObjectID>,
            ) => Promise<Array<ObjectID>>;
          },
          "findProbeIdsOfDevices",
        )
        .mockImplementation(findProbeIds as never);

      await onUpdateSuccessOf(service)(
        {
          updateBy: {
            query: {},
            data: { monitoringMethod: "Probe" },
            props: { isRoot: true },
          },
          carryForward: {
            previousDevices: [],
            wasMonitorBackedByDeviceId: { [deviceId.toString()]: true },
          },
        },
        [deviceId],
      );
      await flushPromises();

      expect(writes).toContainEqual(
        expect.objectContaining({
          id: deviceId,
          data: expect.objectContaining({
            isPollingEnabled: true,
            nextPollAt: expect.any(Date),
          }),
        }),
      );
      expect(findProbeIds).toHaveBeenCalledWith([deviceId]);
      expect(marks()).toEqual([
        `${probeId.toString()} ${ProbePendingWorkFeature.NetworkDevices}`,
      ]);
    });

    test("a device that stays on its bound monitor is not marked", async () => {
      const service: NetworkDeviceServiceType = new NetworkDeviceServiceType();
      const deviceId: ObjectID = ObjectID.generate();
      jest
        .spyOn(service, "updateColumnsByIdWithoutHooks")
        .mockResolvedValue(undefined as never);
      const findProbeIds: Mock = jest.fn(async (): Promise<Array<ObjectID>> => {
        return [ObjectID.generate()];
      });
      jest
        .spyOn(
          service as unknown as {
            findProbeIdsOfDevices: (
              ids: Array<ObjectID>,
            ) => Promise<Array<ObjectID>>;
          },
          "findProbeIdsOfDevices",
        )
        .mockImplementation(findProbeIds as never);

      // It was a Probe device already: "Probe" again is no transition.
      await onUpdateSuccessOf(service)(
        {
          updateBy: {
            query: {},
            data: { monitoringMethod: "Probe" },
            props: { isRoot: true },
          },
          carryForward: {
            previousDevices: [],
            wasMonitorBackedByDeviceId: { [deviceId.toString()]: false },
          },
        },
        [deviceId],
      );
      await flushPromises();

      expect(markSpy).not.toHaveBeenCalled();
    });
  });

  describe("a data store", () => {
    const first: ObjectID = ObjectID.generate();
    const second: ObjectID = ObjectID.generate();

    function captureStoreQueries(): Array<CapturedStatement> {
      return captureClaimQueries(DataStoreService, [
        { probeId: first.toString() },
        { probeId: second.toString() },
      ]);
    }

    test("made due for its content scan: each probe the stores are on is marked for Data Security, from the one statement", async () => {
      const statements: Array<CapturedStatement> = captureStoreQueries();

      await DataStoreService.makeDueNow({
        dataStoreIds: [ObjectID.generate()],
        dueColumns: ["nextContentScanAt", "notADueColumn"],
      });

      expect(statements).toHaveLength(1);
      expect(statements[0]!.sql.replace(/\s+/g, " ").trim()).toContain(
        'SELECT DISTINCT "scanProbeId"::text AS "probeId" FROM "madeDue" WHERE "scanProbeId" IS NOT NULL',
      );
      expect(marks()).toEqual([
        `${first.toString()} ${ProbePendingWorkFeature.DataSecurity}`,
        `${second.toString()} ${ProbePendingWorkFeature.DataSecurity}`,
      ]);
    });

    test("made due for its tables' collection only: Data Observability only", async () => {
      captureStoreQueries();

      await DataStoreService.makeDueNow({
        dataStoreIds: [ObjectID.generate()],
        dueColumns: ["nextTableHealthCollectionAt"],
      });

      expect(marks()).toEqual([
        `${first.toString()} ${ProbePendingWorkFeature.DataObservability}`,
        `${second.toString()} ${ProbePendingWorkFeature.DataObservability}`,
      ]);
    });

    test("a project's stores made due for both - its content scan turned back on, say: each probe once, for both", async () => {
      captureStoreQueries();

      await DataStoreService.makeDueNowForProjects({
        projectIds: [ObjectID.generate()],
        dueColumns: [...PROBE_STORE_DUE_COLUMNS],
      });

      expect(marks()).toEqual([
        `${first.toString()} ${ProbePendingWorkFeature.DataObservability}`,
        `${first.toString()} ${ProbePendingWorkFeature.DataSecurity}`,
        `${second.toString()} ${ProbePendingWorkFeature.DataObservability}`,
        `${second.toString()} ${ProbePendingWorkFeature.DataSecurity}`,
      ]);
    });

    test("nothing made due - no due column, or no store id - runs nothing and marks nothing", async () => {
      const statements: Array<CapturedStatement> = captureStoreQueries();

      await DataStoreService.makeDueNow({
        dataStoreIds: [ObjectID.generate()],
        dueColumns: [],
      });
      await DataStoreService.makeDueNow({
        dataStoreIds: [new ObjectID("not-an-id")],
        dueColumns: [...PROBE_STORE_DUE_COLUMNS],
      });

      expect(statements).toHaveLength(0);
      expect(markSpy).not.toHaveBeenCalled();
    });

    test("every due column a probe store has names the probe work it comes due for", () => {
      expect(Object.keys(PROBE_STORE_DUE_COLUMN_FEATURES).sort()).toEqual(
        [...PROBE_STORE_DUE_COLUMNS].sort(),
      );
    });
  });

  describe("the statement that makes rows due", () => {
    test("with a probe column, answers each probe of the rows it matched once, and makes them due as before", () => {
      const without: string = getMakeDueNowStatement({
        table: "Thing",
        dueColumns: ["nextAt"],
        idColumn: "_id",
        where: `"probeId" IS NOT NULL`,
      })
        .replace(/\s+/g, " ")
        .trim();
      const withProbes: string = getMakeDueNowStatement({
        table: "Thing",
        dueColumns: ["nextAt"],
        idColumn: "_id",
        where: `"probeId" IS NOT NULL`,
        probeColumn: "probeId",
      })
        .replace(/\s+/g, " ")
        .trim();

      expect(withProbes).toBe(
        `WITH "madeDue" AS ( ${without} RETURNING "probeId" ) SELECT DISTINCT "probeId"::text AS "probeId" FROM "madeDue" WHERE "probeId" IS NOT NULL`,
      );
      expect(without).toBe(
        `UPDATE "Thing" SET "nextAt" = LEAST(COALESCE("nextAt", $2::timestamptz), $2::timestamptz) WHERE "_id" = ANY($1::uuid[]) AND "deletedAt" IS NULL AND "probeId" IS NOT NULL`,
      );
    });

    test("reads only the probes that are ids", () => {
      const probe: ObjectID = ObjectID.generate();

      expect(
        readMadeDueProbeIds([
          { probeId: probe.toString() },
          { probeId: "not-an-id" },
          { probeId: null },
          { probeId: 7 },
          null,
          {},
        ]),
      ).toEqual([probe.toString()]);
      expect(readMadeDueProbeIds(undefined)).toEqual([]);
      expect(readMadeDueProbeIds([[], 0])).toEqual([]);
    });
  });
});
