import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import logger from "../../../Server/Utils/Logger";
import WorkflowListeners from "../../../Server/Utils/Workflow/WorkflowListeners";
import ObjectID from "../../../Types/ObjectID";
import Text from "../../../Types/Text";
import API from "../../../Utils/API";
import {
  AN_INCIDENT,
  KINDS,
  Kind,
  PROJECT_ID,
  READ_FAILURE,
  RECORD_ID,
  World,
  WriteRecorders,
  rootProps,
  useDatabase,
  useWriteRecorders,
} from "./WriteWorld";
import type { SpyInstance } from "jest-mock";
import { beforeEach, describe, expect, jest, test } from "@jest/globals";

jest.mock("../../../Server/Utils/Logger");

/*
 * AN UPDATE OR A DELETE OF SEVERAL ROWS ASKS ONCE WHETHER A WORKFLOW
 * LISTENS, AND ONCE WHICH OF ITS ROWS ARE PRIVATE (#12195).
 *
 * Each row's workflow event asked for itself (onTriggerWorkflow): a read of
 * whether a workflow of its project listens (WorkflowListeners, a Valkey
 * round trip) and, when one did, a read of whether the row is a private
 * incident, alert or episode or part of one - for a delete of 500 notes,
 * 500 of each, one after the other, before the delete's own hook ran. Now
 * an update or a delete asks once for all its rows
 * (DatabaseService.getWorkflowEventsOfRows): once a project, and once for
 * the rows a workflow listens to.
 *
 * And a delete asks before its DELETE. Asked afterwards, its rows were gone:
 * a private incident, or a note of one, read as nothing - not private - and
 * its On Delete went to the project's workflows.
 *
 *   - a delete of five rows of one project: one lookup of the project's
 *     listeners, one read of which rows are private, made before the DELETE;
 *     every row's event posted, none for a row that was private, none - each
 *     row's cause logged - when the read fails; nothing read when no
 *     workflow listens;
 *   - a delete across two projects: each project asked once, privacy read
 *     only of the rows a workflow listens to;
 *   - an update of five rows: one lookup and one read too;
 *   - onTriggerWorkflow handed what was asked asks nothing more.
 *
 * Through DatabaseService's real deleteBy and updateBy, the database left out
 * (WriteWorld): an incident is private by its own row, an internal note by
 * its incident's.
 */

const { posted }: WriteRecorders = useWriteRecorders();

// Five rows of one project, as a bulk delete or a cleanup names them.
const ROW_IDS: Array<string> = [
  "6ba7b810-9dad-41d1-80b4-00c04fd4b311",
  "6ba7b810-9dad-41d1-80b4-00c04fd4b312",
  "6ba7b810-9dad-41d1-80b4-00c04fd4b313",
  "6ba7b810-9dad-41d1-80b4-00c04fd4b314",
  "6ba7b810-9dad-41d1-80b4-00c04fd4b315",
];

const OTHER_PROJECT_ID: ObjectID = new ObjectID(
  "6ba7b810-9dad-41d1-80b4-00c04fd4b399",
);

let errors: SpyInstance<typeof logger.error>;

beforeEach(() => {
  // The logger is a mock of the module's (jest.mock above): each test reads its own calls.
  errors = jest.spyOn(logger, "error");
  errors.mockClear();
});

// The table, as a workflow's trigger and the workflow service's route name it.
function routeOf(kind: Kind<BaseModel>): string {
  return Text.pascalCaseToDashes(new kind.modelType().tableName!);
}

// Each lookup of whether a workflow of a project listens: whose, and to what.
function listenerLookups(): Array<{
  projectId: string;
  triggerIds: Array<string>;
}> {
  return (
    WorkflowListeners.isAnyListening as unknown as jest.Mock
  ).mock.calls.map(
    (
      call: Array<unknown>,
    ): { projectId: string; triggerIds: Array<string> } => {
      const asked: { projectId: ObjectID; triggerIds: Array<string> } =
        call[0] as { projectId: ObjectID; triggerIds: Array<string> };

      return {
        projectId: asked.projectId.toString(),
        triggerIds: asked.triggerIds,
      };
    },
  );
}

// A read of which rows are private: which rows, and what the repository had written by then.
interface PrivacyAsk {
  ids: Array<string>;
  writtenBefore: Array<string>;
}

// Records each read of which rows are private, and makes it as before.
function recordPrivacyAsks(world: World): Array<PrivacyAsk> {
  const asks: Array<PrivacyAsk> = [];
  const read: (ids: Array<ObjectID>) => Promise<Set<string>> =
    world.service.getPrivateRecordIds.bind(world.service);

  jest
    .spyOn(world.service, "getPrivateRecordIds")
    .mockImplementation(async (ids: Array<ObjectID>) => {
      asks.push({
        ids: ids.map((id: ObjectID): string => {
          return id.toString();
        }),
        writtenBefore: [...world.written],
      });

      return await read(ids);
    });

  return asks;
}

// What was logged about a private-record read that failed.
function loggedCauses(): Array<string> {
  return errors.mock.calls
    .map((call: Array<unknown>): string => {
      return String(call[0]);
    })
    .filter((message: string): boolean => {
      return message.includes(READ_FAILURE);
    });
}

// The private-record reads of `kind`'s rows: its own, and the incident a note names.
function privacyReadsOf(kind: Kind<BaseModel>): Array<string> {
  return kind.isPrivateBy === "itself"
    ? ["itself"]
    : ["itself", "its incident"];
}

async function deleteAll(world: World): Promise<number> {
  return await world.service.deleteBy({
    query: { projectId: PROJECT_ID } as never,
    limit: 10,
    skip: 0,
    props: rootProps(),
  });
}

describe.each(KINDS)(
  "a delete of five rows of $name, in one project",
  (kind: Kind<BaseModel>) => {
    test("asks once whether a workflow listens and once which rows are private - before the DELETE - and posts every row's event", async () => {
      const world: World = useDatabase(kind, "not private", ROW_IDS);
      const asks: Array<PrivacyAsk> = recordPrivacyAsks(world);

      await expect(deleteAll(world)).resolves.toBe(5);

      expect(listenerLookups()).toEqual([
        {
          projectId: PROJECT_ID.toString(),
          triggerIds: [`${routeOf(kind)}-on-delete`],
        },
      ]);
      // One read, of every row, while the rows were there: before the DELETE.
      expect(asks).toEqual([{ ids: ROW_IDS, writtenBefore: [] }]);
      expect(world.privacyReads).toEqual(privacyReadsOf(kind));
      expect(world.written).toEqual(["delete"]);
      expect(posted).toEqual(
        ROW_IDS.map((id: string): string => {
          return `${routeOf(kind)} on-delete ${id}`;
        }),
      );
      expect(loggedCauses()).toEqual([]);
      expect(world.service.successHooks).toEqual(["delete: 5"]);
    });

    test("posts no event for rows that were private, asking once each, and logs nothing", async () => {
      const world: World = useDatabase(kind, "private", ROW_IDS);
      const asks: Array<PrivacyAsk> = recordPrivacyAsks(world);

      await expect(deleteAll(world)).resolves.toBe(5);

      expect(listenerLookups()).toHaveLength(1);
      expect(asks).toEqual([{ ids: ROW_IDS, writtenBefore: [] }]);
      expect(world.privacyReads).toEqual(privacyReadsOf(kind));
      expect(posted).toEqual([]);
      expect(loggedCauses()).toEqual([]);
      // The delete itself is as before.
      expect(world.written).toEqual(["delete"]);
      expect(world.service.successHooks).toEqual(["delete: 5"]);
      expect(world.service.errorHooks).toEqual([]);
    });

    test("whose privacy read fails: deletes them all, posts nothing, and logs each row's cause", async () => {
      const world: World = useDatabase(kind, "fails", ROW_IDS);
      const asks: Array<PrivacyAsk> = recordPrivacyAsks(world);

      await expect(deleteAll(world)).resolves.toBe(5);

      expect(listenerLookups()).toHaveLength(1);
      expect(asks).toHaveLength(1);
      expect(posted).toEqual([]);

      const causes: Array<string> = loggedCauses();

      expect(causes).toHaveLength(ROW_IDS.length);

      ROW_IDS.forEach((id: string, index: number) => {
        expect(causes[index]).toContain(id);
        expect(causes[index]).toContain("workflow");
      });

      expect(world.written).toEqual(["delete"]);
      expect(world.service.successHooks).toEqual(["delete: 5"]);
      expect(world.service.errorHooks).toEqual([]);
    });

    test("that no workflow listens to: asks once, reads nothing of the rows, posts nothing", async () => {
      const world: World = useDatabase(kind, "not private", ROW_IDS);
      const asks: Array<PrivacyAsk> = recordPrivacyAsks(world);

      jest
        .spyOn(WorkflowListeners, "isAnyListening")
        .mockResolvedValue(false as never);

      await expect(deleteAll(world)).resolves.toBe(5);

      expect(listenerLookups()).toHaveLength(1);
      expect(asks).toEqual([]);
      expect(world.privacyReads).toEqual([]);
      expect(posted).toEqual([]);
    });

    test("of one row: asks once of each, before the DELETE, as a delete of one by its id does", async () => {
      const world: World = useDatabase(kind, "private", [RECORD_ID]);
      const asks: Array<PrivacyAsk> = recordPrivacyAsks(world);

      await expect(
        world.service.deleteOneById({
          id: new ObjectID(RECORD_ID),
          props: rootProps(),
        }),
      ).resolves.toBe(1);

      expect(listenerLookups()).toHaveLength(1);
      expect(asks).toEqual([{ ids: [RECORD_ID], writtenBefore: [] }]);
      expect(posted).toEqual([]);
    });
  },
);

describe("a delete across two projects", () => {
  // Three rows of the project, two of another - interleaved, as a query by anything else finds them.
  const OWN_IDS: Array<string> = [ROW_IDS[0]!, ROW_IDS[2]!, ROW_IDS[4]!];
  const OTHER_IDS: Array<string> = [ROW_IDS[1]!, ROW_IDS[3]!];

  const ACROSS_PROJECTS: Kind<BaseModel> = {
    ...(AN_INCIDENT as unknown as Kind<BaseModel>),
    row: (id: string): BaseModel => {
      const row: BaseModel = AN_INCIDENT.row(id);

      if (OTHER_IDS.includes(id)) {
        (row as unknown as { projectId: ObjectID }).projectId =
          OTHER_PROJECT_ID;
      }

      return row;
    },
  };

  test("asks each project once, and reads privacy only of the rows a workflow of theirs listens to", async () => {
    const world: World = useDatabase(ACROSS_PROJECTS, "not private", ROW_IDS);
    const asks: Array<PrivacyAsk> = recordPrivacyAsks(world);

    // Its live updates go to each row's project, not only to PROJECT_ID's.
    jest
      .spyOn(world.service, "onTriggerRealtime")
      .mockResolvedValue(undefined as never);

    // A workflow of the project listens; none of the other's does.
    jest
      .spyOn(WorkflowListeners, "isAnyListening")
      .mockImplementation(
        async (asked: {
          projectId: ObjectID;
          triggerIds: Array<string>;
        }): Promise<boolean> => {
          return asked.projectId.toString() === PROJECT_ID.toString();
        },
      );

    // As root, with no project: each row's event goes to its own project.
    await expect(
      world.service.deleteBy({
        query: {} as never,
        limit: 10,
        skip: 0,
        props: { isRoot: true },
      }),
    ).resolves.toBe(5);

    expect(
      listenerLookups().map((lookup: { projectId: string }): string => {
        return lookup.projectId;
      }),
    ).toEqual([PROJECT_ID.toString(), OTHER_PROJECT_ID.toString()]);
    expect(asks).toEqual([{ ids: OWN_IDS, writtenBefore: [] }]);
    expect(posted).toEqual(
      OWN_IDS.map((id: string): string => {
        return `incident on-delete ${id}`;
      }),
    );
  });
});

describe.each(KINDS)(
  "an update of five rows of $name, in one project",
  (kind: Kind<BaseModel>) => {
    async function updateAll(world: World): Promise<number> {
      return await world.service.updateBy({
        query: { projectId: PROJECT_ID } as never,
        data: kind.change as never,
        limit: 10,
        skip: 0,
        props: rootProps(),
      });
    }

    test("asks once whether a workflow listens and once which rows are private - once they are written - and posts every row's event", async () => {
      const world: World = useDatabase(kind, "not private", ROW_IDS);
      const asks: Array<PrivacyAsk> = recordPrivacyAsks(world);

      await expect(updateAll(world)).resolves.toBe(5);

      // Its On Update, and its On Create or Update, as onTriggerWorkflow asks of one row.
      expect(listenerLookups()).toEqual([
        {
          projectId: PROJECT_ID.toString(),
          triggerIds: [
            `${routeOf(kind)}-on-update`,
            `${routeOf(kind)}-on-create-or-update`,
          ],
        },
      ]);
      // What the rows are now they are written decides: every write came before the read.
      expect(asks).toHaveLength(1);
      expect(asks[0]!.ids).toEqual(ROW_IDS);
      expect(asks[0]!.writtenBefore.length).toBeGreaterThan(0);
      expect(asks[0]!.writtenBefore).toEqual(world.written);
      expect(world.privacyReads).toEqual(privacyReadsOf(kind));
      expect(posted).toEqual(
        ROW_IDS.map((id: string): string => {
          return `${routeOf(kind)} on-update ${id}`;
        }),
      );
    });

    test("posts no event for rows that are private, asking once each", async () => {
      const world: World = useDatabase(kind, "private", ROW_IDS);
      const asks: Array<PrivacyAsk> = recordPrivacyAsks(world);

      await expect(updateAll(world)).resolves.toBe(5);

      expect(listenerLookups()).toHaveLength(1);
      expect(asks).toHaveLength(1);
      expect(posted).toEqual([]);
      expect(loggedCauses()).toEqual([]);
    });

    test("whose privacy read fails: writes them all, posts nothing, and logs each row's cause", async () => {
      const world: World = useDatabase(kind, "fails", ROW_IDS);

      await expect(updateAll(world)).resolves.toBe(5);

      expect(listenerLookups()).toHaveLength(1);
      expect(posted).toEqual([]);
      expect(loggedCauses()).toHaveLength(ROW_IDS.length);
      expect(world.service.successHooks).toEqual(["update: 5"]);
    });

    test("that no workflow listens to: asks once and reads nothing of the rows", async () => {
      const world: World = useDatabase(kind, "not private", ROW_IDS);
      const asks: Array<PrivacyAsk> = recordPrivacyAsks(world);

      jest
        .spyOn(WorkflowListeners, "isAnyListening")
        .mockResolvedValue(false as never);

      await expect(updateAll(world)).resolves.toBe(5);

      expect(listenerLookups()).toHaveLength(1);
      expect(asks).toEqual([]);
      expect(posted).toEqual([]);
    });
  },
);

describe("onTriggerWorkflow handed what a write asked", () => {
  test("asks nothing more: neither whether a workflow listens, nor whether the record is private", async () => {
    const world: World = useDatabase(
      AN_INCIDENT as unknown as Kind<BaseModel>,
      "fails",
    );
    const asks: Array<PrivacyAsk> = recordPrivacyAsks(world);

    await world.service.onTriggerWorkflow(
      new ObjectID(RECORD_ID),
      PROJECT_ID,
      "on-delete",
      undefined,
      { isListenedTo: true, precomputedPrivacy: { isPrivate: false } },
    );
    await world.service.onTriggerWorkflow(
      new ObjectID(ROW_IDS[0]!),
      PROJECT_ID,
      "on-delete",
      undefined,
      { isListenedTo: true, precomputedPrivacy: { isPrivate: true } },
    );
    await world.service.onTriggerWorkflow(
      new ObjectID(ROW_IDS[1]!),
      PROJECT_ID,
      "on-delete",
      undefined,
      { isListenedTo: false },
    );

    expect(listenerLookups()).toEqual([]);
    expect(asks).toEqual([]);
    expect(posted).toEqual([`incident on-delete ${RECORD_ID}`]);
  });

  test("handed nothing, asks both itself, as a write of its own does (a note published, a reminder moved on)", async () => {
    const world: World = useDatabase(
      AN_INCIDENT as unknown as Kind<BaseModel>,
      "not private",
    );
    const asks: Array<PrivacyAsk> = recordPrivacyAsks(world);

    await world.service.onTriggerWorkflow(
      new ObjectID(RECORD_ID),
      PROJECT_ID,
      "on-update",
    );

    expect(listenerLookups()).toHaveLength(1);
    expect(asks).toEqual([{ ids: [RECORD_ID], writtenBefore: [] }]);
    expect(posted).toEqual([`incident on-update ${RECORD_ID}`]);
  });

  test("a post is still not waited for", async () => {
    const world: World = useDatabase(
      AN_INCIDENT as unknown as Kind<BaseModel>,
      "not private",
    );
    let isPostDone: boolean = false;

    jest.spyOn(API, "post").mockImplementation((() => {
      return new Promise<void>((resolve: () => void) => {
        setTimeout(() => {
          isPostDone = true;
          resolve();
        }, 50);
      });
    }) as never);

    await world.service.onTriggerWorkflow(
      new ObjectID(RECORD_ID),
      PROJECT_ID,
      "on-delete",
      undefined,
      { isListenedTo: true, precomputedPrivacy: { isPrivate: false } },
    );

    expect(isPostDone).toBe(false);
  });
});
