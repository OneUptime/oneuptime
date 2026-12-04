import DatabaseService from "../../../Server/Services/DatabaseService";
import AlertOwnerTeamService from "../../../Server/Services/AlertOwnerTeamService";
import AlertOwnerUserService from "../../../Server/Services/AlertOwnerUserService";
import AuditLogService from "../../../Server/Services/AuditLogService";
import IncidentOwnerTeamService from "../../../Server/Services/IncidentOwnerTeamService";
import IncidentOwnerUserService from "../../../Server/Services/IncidentOwnerUserService";
import Realtime from "../../../Server/Utils/Realtime";
import RealtimeReaders from "../../../Server/Utils/Realtime/RealtimeReaders";
import {
  NO_READER_ACCESS,
  RealtimeReadAccess,
} from "../../../Server/Utils/Realtime/RealtimeReadAccess";
import AlertOwnerTeam from "../../../Models/DatabaseModels/AlertOwnerTeam";
import AlertOwnerUser from "../../../Models/DatabaseModels/AlertOwnerUser";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import IncidentOwnerTeam from "../../../Models/DatabaseModels/IncidentOwnerTeam";
import IncidentOwnerUser from "../../../Models/DatabaseModels/IncidentOwnerUser";
import ObjectID from "../../../Types/ObjectID";
import ModelEventType from "../../../Types/Realtime/ModelEventType";
import { useInMemoryTable } from "../TestingUtils/InMemoryRepository";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

// Every refusal below is deliberate; @CaptureSpan logs each one's stack.
jest.mock("../../../Server/Utils/Logger");

/*
 * AN INCIDENT'S OR AN ALERT'S OWNERS ANNOUNCE WHO IS ADDED AND TAKEN OFF
 * (#12591).
 *
 * Active Incidents and Active Alerts redraw their rows as their records
 * change, but an owner is a row of its own table, which announced nothing:
 * an owner someone else added or took off showed on an open list minutes
 * later. The four owner tables now announce the rows created and deleted
 * in them - with their service's own read deciding who hears of each, so
 * an owner of a private incident is heard of only by those who see it - and
 * the lists read their rows' owners again (useResourceOwners). An owner
 * changed in place - told of what it owns - is not announced: nothing a
 * list shows changed.
 *
 * The real services and the real write pipeline, without Postgres
 * (InMemoryRepository).
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
);
// The incident or the alert owned.
const RECORD_ID: string = "b0000000-0000-4000-8000-00000000000b";
const USER_ID: string = "c0000000-0000-4000-8000-00000000000c";
const TEAM_ID: string = "d0000000-0000-4000-8000-00000000000d";
const OWNER_ROW_ID: string = "e0000000-0000-4000-8000-00000000000e";

interface OwnerTable {
  what: string;
  service: DatabaseService<BaseModel>;
  modelType: { new (): BaseModel };
  // The owner row's columns: what it owns, and who owns it.
  columns: Record<string, string>;
}

const OWNER_TABLES: Array<OwnerTable> = [
  {
    what: "an incident's owner",
    service: IncidentOwnerUserService as unknown as DatabaseService<BaseModel>,
    modelType: IncidentOwnerUser,
    columns: { incidentId: RECORD_ID, userId: USER_ID },
  },
  {
    what: "an incident's owning team",
    service: IncidentOwnerTeamService as unknown as DatabaseService<BaseModel>,
    modelType: IncidentOwnerTeam,
    columns: { incidentId: RECORD_ID, teamId: TEAM_ID },
  },
  {
    what: "an alert's owner",
    service: AlertOwnerUserService as unknown as DatabaseService<BaseModel>,
    modelType: AlertOwnerUser,
    columns: { alertId: RECORD_ID, userId: USER_ID },
  },
  {
    what: "an alert's owning team",
    service: AlertOwnerTeamService as unknown as DatabaseService<BaseModel>,
    modelType: AlertOwnerTeam,
    columns: { alertId: RECORD_ID, teamId: TEAM_ID },
  },
];

const CASES: Array<[string, OwnerTable]> = OWNER_TABLES.map(
  (table: OwnerTable): [string, OwnerTable] => {
    return [table.what, table];
  },
);

interface EmittedEvent {
  tenantId: unknown;
  eventType: ModelEventType;
  modelId: ObjectID;
  modelType: unknown;
  access: RealtimeReadAccess;
}

let emitted: jest.SpyInstance;
let snapshot: jest.SpyInstance;

function eventsSent(): Array<EmittedEvent> {
  return emitted.mock.calls.map((call: Array<unknown>): EmittedEvent => {
    return call[0] as EmittedEvent;
  });
}

/*
 * The owner table in memory, with what a write calls on its way out
 * stubbed - except onTriggerRealtime, the real one, so a write is followed
 * all the way to Realtime.emitModelEvent.
 */
function inMemory(
  table: OwnerTable,
  rows: Array<Record<string, unknown>>,
): ReturnType<typeof useInMemoryTable> {
  const inMemoryTable: ReturnType<typeof useInMemoryTable> = useInMemoryTable(
    table.service,
    rows,
  );

  (
    table.service.onTriggerRealtime as unknown as jest.SpyInstance
  ).mockRestore();

  return inMemoryTable;
}

function ownerRow(table: OwnerTable): Record<string, unknown> {
  return {
    _id: OWNER_ROW_ID,
    projectId: PROJECT_ID.toString(),
    ...table.columns,
    isOwnerNotified: false,
  };
}

beforeEach(() => {
  RealtimeReaders.clear();

  jest.spyOn(AuditLogService, "recordCreate").mockResolvedValue(undefined);
  jest.spyOn(AuditLogService, "recordUpdate").mockResolvedValue(undefined);
  jest.spyOn(AuditLogService, "recordDelete").mockResolvedValue(undefined);

  // Realtime runs on this server; nobody listens before the write.
  jest.spyOn(Realtime, "isInitialized").mockReturnValue(true);
  snapshot = jest
    .spyOn(Realtime, "snapshotReadAccess")
    .mockResolvedValue(NO_READER_ACCESS);
  emitted = jest.spyOn(Realtime, "emitModelEvent").mockResolvedValue(undefined);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("the owner tables announce who is added and taken off", () => {
  test("each announces its rows created and deleted, never changed", () => {
    for (const table of OWNER_TABLES) {
      expect([
        table.what,
        new table.modelType().enableRealtimeEventsOn,
      ]).toEqual([table.what, { create: true, delete: true }]);
    }
  });

  test.each(CASES)(
    "%s added is announced: its row's id, in its project, heard by whoever its service's read lets read it",
    async (_what: string, table: OwnerTable) => {
      inMemory(table, []);

      const owner: BaseModel = new table.modelType();
      owner.setColumnValue("projectId", PROJECT_ID);

      for (const [column, value] of Object.entries(table.columns)) {
        owner.setColumnValue(column, new ObjectID(value));
      }

      const created: BaseModel = await table.service.create({
        data: owner,
        props: { isRoot: true, ignoreHooks: true },
      });

      expect(eventsSent()).toEqual([
        {
          tenantId: PROJECT_ID,
          eventType: ModelEventType.Create,
          modelId: created.id,
          modelType: table.modelType,
          access: table.service.getRealtimeReadAccess(),
        },
      ]);
    },
  );

  test.each(CASES)(
    "%s taken off is announced, to whoever could read it before it went",
    async (_what: string, table: OwnerTable) => {
      inMemory(table, [ownerRow(table)]);

      await table.service.deleteBy({
        query: { _id: OWNER_ROW_ID },
        limit: 1,
        skip: 0,
        props: { isRoot: true, ignoreHooks: true },
      });

      // Who could read it was asked of its service's read, before the delete.
      expect(snapshot).toHaveBeenCalledWith(
        expect.objectContaining({
          tenantId: PROJECT_ID.toString(),
          modelType: table.modelType,
          modelIds: [new ObjectID(OWNER_ROW_ID)],
          access: table.service.getRealtimeReadAccess(),
        }),
      );
      expect(
        eventsSent().map((event: EmittedEvent): [string, string, string] => {
          return [
            String(event.tenantId),
            event.eventType,
            event.modelId.toString(),
          ];
        }),
      ).toEqual([[PROJECT_ID.toString(), ModelEventType.Delete, OWNER_ROW_ID]]);
    },
  );

  test.each(CASES)(
    "%s told of what it owns - changed in place - is not announced",
    async (_what: string, table: OwnerTable) => {
      const inMemoryTable: ReturnType<typeof useInMemoryTable> = inMemory(
        table,
        [ownerRow(table)],
      );

      await table.service.updateOneById({
        id: new ObjectID(OWNER_ROW_ID),
        data: { isOwnerNotified: true } as never,
        props: { isRoot: true, ignoreHooks: true },
      });

      expect(inMemoryTable.get(OWNER_ROW_ID)?.["isOwnerNotified"]).toBe(true);
      expect(eventsSent()).toEqual([]);
    },
  );
});
