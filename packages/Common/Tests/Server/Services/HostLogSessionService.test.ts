/*
 * PasswordHash carries a TS diagnostic that fails any suite whose require
 * graph reaches it (see HostServiceUpdateLastSeen.test.ts): replaced with a
 * factory, as there.
 */
jest.mock("../../../Server/Utils/PasswordHash", () => {
  return {
    __esModule: true,
    default: {
      hash: jest.fn(),
      verify: jest.fn(),
      generateSalt: jest.fn(),
      needsUpgrade: jest.fn(),
      applyPepper: jest.fn(),
    },
  };
});

import HostLogSessionService, {
  HOSTS_WITH_SESSIONS_MAX_SESSIONS,
  HOSTS_WITH_SESSIONS_TTL_IN_MS,
  NOT_AN_ANDROID_DEVICE_MESSAGE,
  ONLY_CANCEL_MESSAGE,
  SESSION_ALREADY_OPEN_MESSAGE,
  SESSION_OVER_MESSAGE,
} from "../../../Server/Services/HostLogSessionService";
import HostService from "../../../Server/Services/HostService";
import ProjectReferencesService from "../../../Server/Services/ProjectReferencesService";
import CreateBy from "../../../Server/Types/Database/CreateBy";
import UpdateBy from "../../../Server/Types/Database/UpdateBy";
import { OnCreate, OnUpdate } from "../../../Server/Types/Database/Hooks";
import Host from "../../../Models/DatabaseModels/Host";
import HostLogSession from "../../../Models/DatabaseModels/HostLogSession";
import User from "../../../Models/DatabaseModels/User";
import {
  HOST_LOG_SESSION_NOTE_MAX_LENGTH,
  HostLogSessionLevel,
  HostLogSessionStatus,
} from "../../../Types/Host/HostLogSession";
import { NOTE_TOO_LONG_MESSAGE } from "../../../Utils/Host/HostLogSessionNote";
import { JSONObject } from "../../../Types/JSON";
import Name from "../../../Types/Name";
import ObjectID from "../../../Types/ObjectID";
import {
  CANCELLED_MESSAGE,
  DeviceLogSessionReport,
  NOBODY_ALLOWED_MESSAGE,
} from "../../../Utils/Host/AndroidAgentLogSessions";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * Issue #9806: a log session is asked for on an Android device's host, moved
 * on by the device, and cancelled in OneUptime. The service decides what a
 * person may ask for and change, and what the device's reports may change.
 */

const PROJECT_ID: ObjectID = ObjectID.generate();
const HOST_ID: ObjectID = ObjectID.generate();
const USER_ID: ObjectID = ObjectID.generate();

type Hooks = {
  onBeforeCreate: (
    createBy: CreateBy<HostLogSession>,
  ) => Promise<OnCreate<HostLogSession>>;
  onCreatePermitted: (onCreate: OnCreate<HostLogSession>) => Promise<void>;
  onBeforeUpdate: (
    updateBy: UpdateBy<HostLogSession>,
  ) => Promise<OnUpdate<HostLogSession>>;
  onUpdatePermitted: (updateBy: UpdateBy<HostLogSession>) => Promise<void>;
  onCreateSuccess: (
    onCreate: OnCreate<HostLogSession>,
    createdItem: HostLogSession,
  ) => Promise<HostLogSession>;
};

const hooks: Hooks = HostLogSessionService as unknown as Hooks;

/*
 * A create's hooks as DatabaseService runs them: onBeforeCreate, then -
 * once the request has passed every permission check - onCreatePermitted.
 */
async function ask(
  request: CreateBy<HostLogSession>,
): Promise<OnCreate<HostLogSession>> {
  const onCreate: OnCreate<HostLogSession> =
    await hooks.onBeforeCreate(request);
  await hooks.onCreatePermitted(onCreate);
  return onCreate;
}

// An update's hooks the same way: onBeforeUpdate, then onUpdatePermitted.
async function change(
  request: UpdateBy<HostLogSession>,
): Promise<OnUpdate<HostLogSession>> {
  const onUpdate: OnUpdate<HostLogSession> =
    await hooks.onBeforeUpdate(request);
  await hooks.onUpdatePermitted(onUpdate.updateBy);
  return onUpdate;
}

let host: Host | null = null;
let sessions: Array<HostLogSession> = [];
let updates: Array<{ id: string; data: Record<string, unknown> }> = [];

// The name the device's agent sends, and its host's identifier.
const DEVICE_NAME: string = "store-0412-kiosk-02";

function hostNamed(hostIdentifier: string): Host {
  const named: Host = new Host();
  named.hostIdentifier = hostIdentifier;
  return named;
}

function session(data: Partial<HostLogSession>): HostLogSession {
  const row: HostLogSession = new HostLogSession();
  row._id = (data._id || ObjectID.generate()).toString();
  Object.assign(row, data);
  row.hostId = data.hostId || HOST_ID;
  row.projectId = data.projectId || PROJECT_ID;
  // Its device, as a read that selects the host joins it.
  row.host =
    data.host ||
    hostNamed(
      row.hostId.toString() === HOST_ID.toString()
        ? DEVICE_NAME
        : `another-device-${row.hostId.toString()}`,
    );
  return row;
}

function androidHost(): Host {
  const found: Host = new Host();
  found._id = HOST_ID.toString();
  found.osType = "android";
  return found;
}

// A Raw operator's one parameter: QueryHelper.any's values, a comparison's value.
function parameterOf(value: unknown): unknown {
  const parameters: unknown = (
    value as { objectLiteralParameters?: unknown } | undefined
  )?.objectLiteralParameters;

  if (!parameters || typeof parameters !== "object") {
    return undefined;
  }

  return Object.values(parameters)[0];
}

// The statuses a query names: one, or QueryHelper.any's.
function asStatuses(value: unknown): Array<string> | undefined {
  if (typeof value === "string") {
    return [value];
  }

  const values: unknown = parameterOf(value);
  return Array.isArray(values) ? (values as Array<string>) : undefined;
}

/*
 * The rows a query names: by id, by host, by status and by when they
 * ended (QueryHelper.greaterThanEqualTo), as the service asks.
 */
function matching(query: Record<string, unknown>): Array<HostLogSession> {
  return sessions.filter((row: HostLogSession): boolean => {
    if (query["_id"] && row._id?.toString() !== query["_id"]!.toString()) {
      return false;
    }

    if (
      query["hostId"] &&
      row.hostId?.toString() !== query["hostId"]!.toString()
    ) {
      return false;
    }

    if (
      query["projectId"] &&
      row.projectId?.toString() !== query["projectId"]!.toString()
    ) {
      return false;
    }

    const statuses: Array<string> | undefined = asStatuses(query["status"]);

    if (statuses && !statuses.includes(row.status as string)) {
      return false;
    }

    if (query["endedAt"] !== undefined) {
      const since: unknown = parameterOf(query["endedAt"]);

      if (!(since instanceof Date)) {
        throw new Error("This test reads endedAt only as a time it is after.");
      }

      if (!row.endedAt || row.endedAt.getTime() < since.getTime()) {
        return false;
      }
    }

    return true;
  });
}

// The reference checks' hooks are protected: spied through this view of them, typed as they are.
type ReferenceHooks = {
  onBeforeCreate: ProjectReferencesService<HostLogSession>["onBeforeCreate"];
  onBeforeUpdate: ProjectReferencesService<HostLogSession>["onBeforeUpdate"];
};

beforeEach(() => {
  host = androidHost();
  sessions = [];
  updates = [];
  // Each test's sessions are its own: none kept from the one before.
  HostLogSessionService.forgetHostsWithSessions();

  const referenceHooks: ReferenceHooks =
    ProjectReferencesService.prototype as unknown as ReferenceHooks;

  jest.spyOn(referenceHooks, "onBeforeCreate").mockImplementation((async (
    createBy: CreateBy<HostLogSession>,
  ) => {
    return { createBy, carryForward: null };
  }) as never);
  jest.spyOn(referenceHooks, "onBeforeUpdate").mockImplementation((async (
    updateBy: UpdateBy<HostLogSession>,
  ) => {
    return { updateBy, carryForward: null };
  }) as never);
  jest.spyOn(HostService, "findOneBy").mockImplementation((async () => {
    return host;
  }) as never);
  jest
    .spyOn(HostLogSessionService, "findOneBy")
    .mockImplementation((async (args: { query: Record<string, unknown> }) => {
      return matching(args.query)[0] || null;
    }) as never);
  jest.spyOn(HostLogSessionService, "findBy").mockImplementation((async (args: {
    query: Record<string, unknown>;
  }) => {
    return matching(args.query);
  }) as never);
  // The sessions a cancel writes, as the update path reads and holds them.
  jest
    .spyOn(HostLogSessionService, "findRowsAndHoldUpdateToThem")
    .mockImplementation((async (updateBy: UpdateBy<HostLogSession>) => {
      return matching(updateBy.query as Record<string, unknown>);
    }) as never);
  jest
    .spyOn(HostLogSessionService, "updateOneById")
    .mockImplementation((async (args: {
      id: ObjectID;
      data: Record<string, unknown>;
    }) => {
      updates.push({ id: args.id.toString(), data: { ...args.data } });
      const row: HostLogSession | undefined = sessions.find(
        (candidate: HostLogSession): boolean => {
          return candidate._id?.toString() === args.id.toString();
        },
      );
      if (row) {
        Object.assign(row, args.data);
      }
    }) as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

function createBy(data: Partial<HostLogSession>): CreateBy<HostLogSession> {
  const row: HostLogSession = new HostLogSession();
  Object.assign(row, { projectId: PROJECT_ID, hostId: HOST_ID, ...data });
  return {
    data: row,
    props: { tenantId: PROJECT_ID, userId: USER_ID },
  };
}

describe("asking for a log session", () => {
  test("is Requested, for the time asked, and the person at the device has an hour to allow it", async () => {
    const before: number = Date.now();
    const result: OnCreate<HostLogSession> = await ask(
      createBy({
        durationMinutes: 60,
        minimumLevel: HostLogSessionLevel.Debug,
        status: HostLogSessionStatus.Collecting,
      }),
    );
    const data: HostLogSession = result.createBy.data;

    expect(data.status).toBe(HostLogSessionStatus.Requested);
    expect(data.durationMinutes).toBe(60);
    expect(data.minimumLevel).toBe(HostLogSessionLevel.Debug);
    expect(data.expiresAt!.getTime()).toBeGreaterThanOrEqual(
      before + 60 * 60 * 1000 - 1000,
    );
    expect(data.expiresAt!.getTime()).toBeLessThanOrEqual(
      Date.now() + 60 * 60 * 1000 + 1000,
    );
  });

  test("keeps the requester's note as the device will show it: one line, secrets taken out", async () => {
    const data: HostLogSession = (
      await hooks.onBeforeCreate(
        createBy({
          note: "  Checking why the payment app\ncrashes after 6pm, card 4111 1111 1111 1111  ",
        }),
      )
    ).createBy.data;

    expect(data.note).toBe(
      "Checking why the payment app crashes after 6pm, card [card number]",
    );
  });

  test("a note of nothing but spaces is no note", async () => {
    const data: HostLogSession = (
      await hooks.onBeforeCreate(createBy({ note: "  \n  " }))
    ).createBy.data;

    expect(data.note).toBeUndefined();
  });

  test("a note longer than a person may write is refused, before anything is read of the device's sessions", async () => {
    const findBy: unknown = HostLogSessionService.findBy;

    await expect(
      hooks.onBeforeCreate(
        createBy({ note: "a".repeat(HOST_LOG_SESSION_NOTE_MAX_LENGTH + 1) }),
      ),
    ).rejects.toThrow(NOTE_TOO_LONG_MESSAGE);
    expect(findBy).not.toHaveBeenCalled();
  });

  test("starts from 30 minutes at info", async () => {
    const data: HostLogSession = (await hooks.onBeforeCreate(createBy({})))
      .createBy.data;

    expect(data.durationMinutes).toBe(30);
    expect(data.minimumLevel).toBe(HostLogSessionLevel.Info);
  });

  test("is only for an Android device", async () => {
    const server: Host = new Host();
    server._id = HOST_ID.toString();
    server.osType = "linux";
    host = server;

    await expect(hooks.onBeforeCreate(createBy({}))).rejects.toThrow(
      NOT_AN_ANDROID_DEVICE_MESSAGE,
    );
  });

  /*
   * ReferenceNamesReadTogether: the device is a reference with two names, and
   * a write may give either. Both are read, two that disagree are refused,
   * and the device checked is the device saved.
   */
  test("is for the device named by the relation too, and saves it under its ID column", async () => {
    const relation: Host = new Host();
    relation._id = HOST_ID.toString();
    const findHost: unknown = HostService.findOneBy;

    const data: HostLogSession = (
      await hooks.onBeforeCreate(
        createBy({ hostId: undefined, host: relation } as never),
      )
    ).createBy.data;

    expect(data.hostId?.toString()).toBe(HOST_ID.toString());
    expect(findHost).toHaveBeenCalledWith(
      expect.objectContaining({
        query: expect.objectContaining({ _id: expect.anything() }),
      }),
    );
    const askedFor: unknown = (
      (
        findHost as {
          mock: { calls: Array<Array<{ query: { _id: unknown } }>> };
        }
      ).mock.calls[0]![0]!.query._id as ObjectID
    ).toString();
    expect(askedFor).toBe(HOST_ID.toString());
  });

  test("a device named one way under hostId and another under host is refused", async () => {
    const other: Host = new Host();
    other._id = ObjectID.generate().toString();

    await expect(
      hooks.onBeforeCreate(createBy({ host: other } as never)),
    ).rejects.toThrow("Conflicting Host references");
  });

  test("is for a device of the project", async () => {
    host = null;

    await expect(hooks.onBeforeCreate(createBy({}))).rejects.toThrow(
      "not found in this project",
    );
  });

  test("runs for one of the durations offered", async () => {
    await expect(
      hooks.onBeforeCreate(createBy({ durationMinutes: 600 })),
    ).rejects.toThrow("15, 30, 60, 120, 240 minutes");
  });

  test("waits while another session of the device is waiting or running", async () => {
    sessions = [
      session({
        status: HostLogSessionStatus.Collecting,
        endsAt: new Date(Date.now() + 10 * 60 * 1000),
      }),
    ];

    await expect(hooks.onBeforeCreate(createBy({}))).rejects.toThrow(
      SESSION_ALREADY_OPEN_MESSAGE,
    );
  });

  test("does not wait for one the device stopped telling OneUptime about", async () => {
    sessions = [
      session({
        status: HostLogSessionStatus.AwaitingApproval,
        expiresAt: new Date(Date.now() - 30 * 60 * 1000),
      }),
    ];

    const data: HostLogSession = (await ask(createBy({}))).createBy.data;

    expect(data.status).toBe(HostLogSessionStatus.Requested);
  });

  test("nor for one running well past its end with no word from the device", async () => {
    sessions = [
      session({
        status: HostLogSessionStatus.Collecting,
        startedAt: new Date(Date.now() - 70 * 60 * 1000),
        endsAt: new Date(Date.now() - 40 * 60 * 1000),
      }),
    ];

    const data: HostLogSession = (await ask(createBy({}))).createBy.data;

    expect(data.status).toBe(HostLogSessionStatus.Requested);
  });

  test("waits for one whose request ran out only minutes ago: the device may still report it", async () => {
    sessions = [
      session({
        status: HostLogSessionStatus.AwaitingApproval,
        expiresAt: new Date(Date.now() - 5 * 60 * 1000),
      }),
    ];

    await expect(hooks.onBeforeCreate(createBy({}))).rejects.toThrow(
      SESSION_ALREADY_OPEN_MESSAGE,
    );
  });

  /*
   * A hook before the create's permission checks writes nothing a refused
   * create would leave behind (HookWritesAfterPermissionGuard): the stale
   * session is ended once the new one is saved, not while it is asked for.
   */
  test("writes nothing while it is asked for, refused or not", async () => {
    const stale: HostLogSession = session({
      status: HostLogSessionStatus.AwaitingApproval,
      expiresAt: new Date(Date.now() - 30 * 60 * 1000),
    });
    sessions = [stale];

    await hooks.onBeforeCreate(createBy({}));
    await expect(
      hooks.onBeforeCreate(createBy({ durationMinutes: 600 })),
    ).rejects.toThrow("15, 30, 60, 120, 240 minutes");

    expect(updates).toEqual([]);
    expect(stale.status).toBe(HostLogSessionStatus.AwaitingApproval);
  });

  /*
   * HookWritesCallersMayMake: the status and the expiry are nobody's to
   * write, so the hook before the permission checks writes neither - the
   * checks would hold them against the person and refuse every request.
   */
  test("sets nothing of OneUptime's before the permission checks", async () => {
    const data: HostLogSession = (await hooks.onBeforeCreate(createBy({})))
      .createBy.data;

    expect(data.status).toBeUndefined();
    expect(data.expiresAt).toBeUndefined();
  });

  test("once it is saved, the sessions the clock ended are ended in their rows", async () => {
    const stale: HostLogSession = session({
      status: HostLogSessionStatus.AwaitingApproval,
      expiresAt: new Date(Date.now() - 30 * 60 * 1000),
    });
    sessions = [stale];

    const onCreate: OnCreate<HostLogSession> = await hooks.onBeforeCreate(
      createBy({}),
    );
    // The row the create wrote, as the database now holds it.
    const created: HostLogSession = session({
      status: HostLogSessionStatus.Requested,
      expiresAt: new Date(Date.now() + 60 * 60 * 1000),
    });
    sessions.push(created);
    const result: HostLogSession = await hooks.onCreateSuccess(
      onCreate,
      created,
    );

    expect(result).toBe(created);
    // The saved row's device is the one whose sessions are read.
    expect(HostLogSessionService.findBy).toHaveBeenCalledWith(
      expect.objectContaining({
        query: expect.objectContaining({ hostId: created.hostId }),
      }),
    );
    expect(updates).toEqual([
      {
        id: stale._id!.toString(),
        data: {
          status: HostLogSessionStatus.Expired,
          statusMessage: NOBODY_ALLOWED_MESSAGE,
          endedAt: expect.any(Date),
        },
      },
    ]);
    expect(created.status).toBe(HostLogSessionStatus.Requested);
  });

  test("a session it could not end does not undo the request: the device's next exchange ends it", async () => {
    sessions = [
      session({
        status: HostLogSessionStatus.AwaitingApproval,
        expiresAt: new Date(Date.now() - 30 * 60 * 1000),
      }),
    ];
    jest
      .spyOn(HostLogSessionService, "updateOneById")
      .mockImplementation((async () => {
        throw new Error("The database is not reachable.");
      }) as never);
    const created: HostLogSession = session({
      status: HostLogSessionStatus.Requested,
    });

    const onCreate: OnCreate<HostLogSession> = await hooks.onBeforeCreate(
      createBy({}),
    );

    await expect(hooks.onCreateSuccess(onCreate, created)).resolves.toBe(
      created,
    );
  });
});

describe("changing a log session", () => {
  function updateBy(
    data: Partial<HostLogSession>,
    id: string,
  ): UpdateBy<HostLogSession> {
    return {
      query: { _id: id },
      data: data,
      props: { tenantId: PROJECT_ID, userId: USER_ID },
    } as unknown as UpdateBy<HostLogSession>;
  }

  test("a person may cancel one that is waiting or running", async () => {
    const open: HostLogSession = session({
      status: HostLogSessionStatus.AwaitingApproval,
    });
    sessions = [open];

    const result: OnUpdate<HostLogSession> = await change(
      updateBy(
        { status: HostLogSessionStatus.Cancelled },
        open._id!.toString(),
      ),
    );
    const data: HostLogSession = result.updateBy
      .data as unknown as HostLogSession;

    expect(data.status).toBe(HostLogSessionStatus.Cancelled);
    expect(data.statusMessage).toBe(CANCELLED_MESSAGE);
    expect(data.endedAt).toBeInstanceOf(Date);
  });

  // HookWritesCallersMayMake: nobody may write when it ended, or why.
  test("when it ended, and why, are written only once the cancel may be made", async () => {
    const open: HostLogSession = session({
      status: HostLogSessionStatus.Collecting,
    });
    sessions = [open];

    const result: OnUpdate<HostLogSession> = await hooks.onBeforeUpdate(
      updateBy(
        { status: HostLogSessionStatus.Cancelled },
        open._id!.toString(),
      ),
    );
    const data: HostLogSession = result.updateBy
      .data as unknown as HostLogSession;

    expect(data.endedAt).toBeUndefined();
    expect(data.statusMessage).toBeUndefined();
  });

  test("the sessions it checks are the ones it cancels: read held, never by its query", async () => {
    const open: HostLogSession = session({
      status: HostLogSessionStatus.Collecting,
    });
    sessions = [open];

    const update: UpdateBy<HostLogSession> = updateBy(
      { status: HostLogSessionStatus.Cancelled },
      open._id!.toString(),
    );

    await hooks.onBeforeUpdate(update);

    // UpdateChecksReadHeldRows: the cancel is held to the sessions read.
    expect(
      HostLogSessionService.findRowsAndHoldUpdateToThem,
    ).toHaveBeenCalledWith(update, { _id: true, status: true });
    expect(HostLogSessionService.findBy).not.toHaveBeenCalled();
  });

  test("a cancel that reaches no session the person may change judges none, and is held to none", async () => {
    sessions = [];

    const result: OnUpdate<HostLogSession> = await hooks.onBeforeUpdate(
      updateBy(
        { status: HostLogSessionStatus.Cancelled },
        ObjectID.generate().toString(),
      ),
    );

    expect(
      HostLogSessionService.findRowsAndHoldUpdateToThem,
    ).toHaveBeenCalledTimes(1);
    expect((result.updateBy.data as unknown as HostLogSession).status).toBe(
      HostLogSessionStatus.Cancelled,
    );
  });

  test("OneUptime's own writes are not judged: the device's reports go through as they are", async () => {
    const result: OnUpdate<HostLogSession> = await change({
      query: { _id: ObjectID.generate().toString() },
      data: { status: HostLogSessionStatus.Collecting },
      props: { isRoot: true },
    } as unknown as UpdateBy<HostLogSession>);

    expect(
      HostLogSessionService.findRowsAndHoldUpdateToThem,
    ).not.toHaveBeenCalled();
    expect((result.updateBy.data as unknown as HostLogSession).status).toBe(
      HostLogSessionStatus.Collecting,
    );
    // Nothing of a person's cancel is added to them.
    expect(result.updateBy.data).toEqual({
      status: HostLogSessionStatus.Collecting,
    });
  });

  test("cancelling is the only change a person makes", async () => {
    const open: HostLogSession = session({
      status: HostLogSessionStatus.AwaitingApproval,
    });
    sessions = [open];

    await expect(
      hooks.onBeforeUpdate(
        updateBy(
          { status: HostLogSessionStatus.Collecting },
          open._id!.toString(),
        ),
      ),
    ).rejects.toThrow(ONLY_CANCEL_MESSAGE);
  });

  test("one that is over has nothing to cancel", async () => {
    const over: HostLogSession = session({
      status: HostLogSessionStatus.Ended,
    });
    sessions = [over];

    await expect(
      hooks.onBeforeUpdate(
        updateBy(
          { status: HostLogSessionStatus.Cancelled },
          over._id!.toString(),
        ),
      ),
    ).rejects.toThrow(SESSION_OVER_MESSAGE);
  });
});

describe("an exchange with the device's agent", () => {
  async function exchange(
    reports: Array<JSONObject>,
  ): Promise<Array<JSONObject>> {
    const answer: JSONObject = await HostLogSessionService.exchangeWithDevice({
      projectId: PROJECT_ID,
      request: {
        hostName: DEVICE_NAME,
        reports: reports.map((report: JSONObject) => {
          return {
            id: new ObjectID(report["id"] as string),
            status: report["status"] as HostLogSessionStatus,
            statusMessage: report["statusMessage"] as string | undefined,
            startedAt: report["startedAt"] as Date | undefined,
            endsAt: report["endsAt"] as Date | undefined,
          };
        }),
      },
    });

    return answer["sessions"] as Array<JSONObject>;
  }

  test("a device OneUptime has not heard from has no sessions", async () => {
    host = null;

    expect(await exchange([])).toEqual([]);
  });

  test("the device is told the session asked for, with who asked", async () => {
    const requester: User = new User();
    requester.name = new Name("Dana Reyes");
    const asked: HostLogSession = session({
      status: HostLogSessionStatus.Requested,
      durationMinutes: 30,
      minimumLevel: HostLogSessionLevel.Info,
      expiresAt: new Date(Date.now() + 50 * 60 * 1000),
      createdAt: new Date(Date.now() - 10 * 60 * 1000),
    });
    asked.createdByUser = requester;
    sessions = [asked];

    const told: Array<JSONObject> = await exchange([]);

    expect(told).toHaveLength(1);
    expect(told[0]).toMatchObject({
      id: asked._id!.toString(),
      status: "Requested",
      durationMinutes: 30,
      minimumLevel: "info",
      requestedByName: "Dana Reyes",
    });
    expect(told[0]!["note"]).toBeUndefined();
  });

  test("the device is told the requester's note, as it was kept", async () => {
    const asked: HostLogSession = session({
      status: HostLogSessionStatus.Requested,
      durationMinutes: 30,
      expiresAt: new Date(Date.now() + 50 * 60 * 1000),
      note: "Checking why the payment app crashes after 6pm",
    });
    sessions = [asked];
    // The spy beforeEach set.
    const findBy: { mock: { calls: Array<Array<unknown>> } } =
      HostLogSessionService.findBy as unknown as {
        mock: { calls: Array<Array<unknown>> };
      };

    const told: Array<JSONObject> = await exchange([]);

    expect(told[0]).toMatchObject({
      id: asked._id!.toString(),
      note: "Checking why the payment app crashes after 6pm",
    });
    // The note is read with the sessions the device is told.
    expect(
      findBy.mock.calls.some((call: Array<unknown>): boolean => {
        const select: Record<string, unknown> | undefined = (
          call[0] as { select?: Record<string, unknown> }
        ).select;
        return Boolean(select && select["note"]);
      }),
    ).toBe(true);
  });

  test("the device's report moves its session on", async () => {
    const asked: HostLogSession = session({
      status: HostLogSessionStatus.AwaitingApproval,
      expiresAt: new Date(Date.now() + 50 * 60 * 1000),
    });
    sessions = [asked];
    const startedAt: Date = new Date();
    const endsAt: Date = new Date(startedAt.getTime() + 30 * 60 * 1000);

    const told: Array<JSONObject> = await exchange([
      {
        id: asked._id!.toString(),
        status: "Collecting",
        startedAt: startedAt as unknown as string,
        endsAt: endsAt as unknown as string,
      },
    ]);

    expect(updates).toEqual([
      {
        id: asked._id!.toString(),
        data: {
          status: HostLogSessionStatus.Collecting,
          startedAt: startedAt,
          endsAt: endsAt,
        },
      },
    ]);
    expect(told[0]).toMatchObject({ status: "Collecting" });
  });

  test("a report about another device's session is not believed", async () => {
    const other: HostLogSession = session({
      status: HostLogSessionStatus.Collecting,
      hostId: ObjectID.generate(),
    });
    sessions = [other];

    await exchange([{ id: other._id!.toString(), status: "Ended" }]);

    expect(updates).toEqual([]);
    expect(other.status).toBe(HostLogSessionStatus.Collecting);
  });

  test("a cancelled session is told, so the device stops, and stays cancelled", async () => {
    const cancelled: HostLogSession = session({
      status: HostLogSessionStatus.Cancelled,
      endedAt: new Date(Date.now() - 5 * 60 * 1000),
    });
    sessions = [cancelled];

    const told: Array<JSONObject> = await exchange([
      { id: cancelled._id!.toString(), status: "Collecting" },
    ]);

    expect(updates).toEqual([]);
    expect(told[0]).toMatchObject({ status: "Cancelled" });
  });

  test("one cancelled over an hour ago is no longer told", async () => {
    sessions = [
      session({
        status: HostLogSessionStatus.Cancelled,
        endedAt: new Date(Date.now() - 61 * 60 * 1000),
      }),
    ];

    expect(await exchange([])).toEqual([]);
  });
});

/*
 * Issue #12292: every device asks every minute, and there is almost never
 * anything for it. A device with nothing to report, and no session to be
 * told of, is answered without a query; its project's devices with a
 * session are read once a half minute, in two queries, however many
 * devices ask.
 */
describe("a device's exchange when there is nothing for it", () => {
  type Spied = { mock: { calls: Array<Array<unknown>> } };

  function callsOf(method: unknown): Array<Array<unknown>> {
    return (method as Spied).mock.calls;
  }

  // Every read and write the exchange can make, as the spies above saw them.
  function queries(): {
    host: number;
    devicesWithSessions: number;
    sessions: number;
    writes: number;
  } {
    const reads: Array<Array<unknown>> = callsOf(HostLogSessionService.findBy);
    const devicesWithSessions: number = reads.filter(
      (call: Array<unknown>): boolean => {
        return isDevicesRead(call[0]);
      },
    ).length;

    return {
      host: callsOf(HostService.findOneBy).length,
      devicesWithSessions: devicesWithSessions,
      sessions:
        reads.length -
        devicesWithSessions +
        callsOf(HostLogSessionService.findOneBy).length,
      writes: callsOf(HostLogSessionService.updateOneById).length,
    };
  }

  const NONE: {
    host: number;
    devicesWithSessions: number;
    sessions: number;
    writes: number;
  } = { host: 0, devicesWithSessions: 0, sessions: 0, writes: 0 };

  // The read of a project's devices with a session: it joins their host.
  function isDevicesRead(args: unknown): boolean {
    return Boolean(
      (args as { select?: Record<string, unknown> } | undefined)?.select?.[
        "host"
      ],
    );
  }

  function forgetQueries(): void {
    for (const method of [
      HostService.findOneBy,
      HostLogSessionService.findBy,
      HostLogSessionService.findOneBy,
      HostLogSessionService.updateOneById,
    ]) {
      (method as unknown as { mockClear: () => void }).mockClear();
    }
  }

  async function poll(
    hostName: string,
    reports: Array<DeviceLogSessionReport> = [],
  ): Promise<Array<JSONObject>> {
    const answer: JSONObject = await HostLogSessionService.exchangeWithDevice({
      projectId: PROJECT_ID,
      request: { hostName: hostName, reports: reports },
    });

    return answer["sessions"] as Array<JSONObject>;
  }

  function requested(): HostLogSession {
    return session({
      status: HostLogSessionStatus.Requested,
      durationMinutes: 30,
      minimumLevel: HostLogSessionLevel.Info,
      expiresAt: new Date(Date.now() + 50 * 60 * 1000),
      createdAt: new Date(Date.now() - 60 * 1000),
    });
  }

  test("a device with nothing to report and no session is answered without a query, once its project's devices are read", async () => {
    expect(await poll(DEVICE_NAME)).toEqual([]);

    // The project's devices with a session to be told of: none, read once.
    expect(queries()).toEqual({ ...NONE, devicesWithSessions: 2 });

    forgetQueries();

    for (let device: number = 0; device < 50; device++) {
      expect(await poll(`store-0412-kiosk-${device}`)).toEqual([]);
    }

    expect(await poll(DEVICE_NAME)).toEqual([]);
    expect(queries()).toEqual(NONE);
  });

  test("devices asking at the same moment share one read of their project's devices", async () => {
    const answers: Array<Array<JSONObject>> = await Promise.all(
      Array.from({ length: 25 }, (_: unknown, device: number) => {
        return poll(`store-0412-kiosk-${device}`);
      }),
    );

    expect(answers).toEqual(
      Array.from({ length: 25 }, () => {
        return [];
      }),
    );
    expect(queries()).toEqual({ ...NONE, devicesWithSessions: 2 });
  });

  test("a device with a session waiting is told it, by its name in any case, and the project's other devices still cost nothing", async () => {
    const asked: HostLogSession = requested();
    sessions = [asked];

    expect(await poll("  STORE-0412-Kiosk-02 ")).toEqual([
      expect.objectContaining({
        id: asked._id!.toString(),
        status: "Requested",
      }),
    ]);
    expect(queries().host).toBe(1);

    forgetQueries();

    expect(await poll("store-0413-kiosk-01")).toEqual([]);
    expect(queries()).toEqual(NONE);
  });

  test("a session cancelled within the hour is told; one cancelled before it is no reason to ask", async () => {
    sessions = [
      session({
        status: HostLogSessionStatus.Cancelled,
        endedAt: new Date(Date.now() - 5 * 60 * 1000),
      }),
    ];

    expect(await poll(DEVICE_NAME)).toEqual([
      expect.objectContaining({ status: "Cancelled" }),
    ]);

    HostLogSessionService.forgetHostsWithSessions();
    forgetQueries();
    sessions = [
      session({
        status: HostLogSessionStatus.Cancelled,
        endedAt: new Date(Date.now() - 61 * 60 * 1000),
      }),
    ];

    expect(await poll(DEVICE_NAME)).toEqual([]);
    expect(queries()).toEqual({ ...NONE, devicesWithSessions: 2 });
  });

  test("a session the clock has ended keeps its device asked, so its exchange ends it in its row", async () => {
    const stale: HostLogSession = session({
      status: HostLogSessionStatus.AwaitingApproval,
      expiresAt: new Date(Date.now() - 30 * 60 * 1000),
    });
    sessions = [stale];

    expect(await poll(DEVICE_NAME)).toEqual([]);
    expect(updates).toEqual([
      {
        id: stale._id!.toString(),
        data: {
          status: HostLogSessionStatus.Expired,
          statusMessage: NOBODY_ALLOWED_MESSAGE,
          endedAt: expect.any(Date),
        },
      },
    ]);
  });

  test("a device that reports a session is exchanged in full, whatever this process keeps", async () => {
    // Kept: the project has no device with a session.
    expect(await poll(DEVICE_NAME)).toEqual([]);

    const asked: HostLogSession = requested();
    sessions = [asked];
    forgetQueries();

    expect(
      await poll(DEVICE_NAME, [
        {
          id: new ObjectID(asked._id!.toString()),
          status: HostLogSessionStatus.AwaitingApproval,
        },
      ]),
    ).toEqual([
      expect.objectContaining({
        id: asked._id!.toString(),
        status: "AwaitingApproval",
      }),
    ]);
    expect(queries().host).toBe(1);
  });

  test("a session asked for in this process is told at the device's next exchange", async () => {
    expect(await poll(DEVICE_NAME)).toEqual([]);

    const onCreate: OnCreate<HostLogSession> = await ask(createBy({}));
    const created: HostLogSession = requested();
    sessions.push(created);
    await hooks.onCreateSuccess(onCreate, created);

    expect(await poll(DEVICE_NAME)).toEqual([
      expect.objectContaining({ id: created._id!.toString() }),
    ]);
  });

  test("one asked for in another process is told once this one reads its devices again: within half a minute", async () => {
    const start: number = Date.now();
    const clock: { mockReturnValue: (value: number) => void } = jest
      .spyOn(Date, "now")
      .mockReturnValue(start);

    expect(await poll(DEVICE_NAME)).toEqual([]);

    // Saved by another process: this one was not told.
    const asked: HostLogSession = requested();
    sessions = [asked];

    clock.mockReturnValue(start + HOSTS_WITH_SESSIONS_TTL_IN_MS - 1);
    expect(await poll(DEVICE_NAME)).toEqual([]);

    clock.mockReturnValue(start + HOSTS_WITH_SESSIONS_TTL_IN_MS);
    expect(await poll(DEVICE_NAME)).toEqual([
      expect.objectContaining({ id: asked._id!.toString() }),
    ]);
  });

  test("a read of the devices begun before a session was asked for here is not kept", async () => {
    let entered!: () => void;
    const hasEntered: Promise<void> = new Promise<void>(
      (resolve: () => void): void => {
        entered = resolve;
      },
    );
    let release!: () => void;
    const released: Promise<void> = new Promise<void>(
      (resolve: () => void): void => {
        release = resolve;
      },
    );
    let held: boolean = true;

    jest
      .spyOn(HostLogSessionService, "findBy")
      .mockImplementation((async (args: { query: Record<string, unknown> }) => {
        if (held && isDevicesRead(args)) {
          entered();
          await released;
        }

        return matching(args.query);
      }) as never);

    const first: Promise<Array<JSONObject>> = poll(DEVICE_NAME);
    await hasEntered;

    // Asked for while the read is under way, which did not see it.
    HostLogSessionService.forgetHostsWithSessions(PROJECT_ID);
    release();
    expect(await first).toEqual([]);
    held = false;

    const asked: HostLogSession = requested();
    sessions = [asked];

    expect(await poll(DEVICE_NAME)).toEqual([
      expect.objectContaining({ id: asked._id!.toString() }),
    ]);
  });

  test("a project whose devices cannot be known exactly is exchanged as it always was", async () => {
    // A host identifier that Postgres and JavaScript may fold apart.
    sessions = [
      session({
        status: HostLogSessionStatus.Requested,
        hostId: ObjectID.generate(),
        host: hostNamed("KİOSK-İSTANBUL-01"),
      }),
    ];

    expect(await poll(DEVICE_NAME)).toEqual([]);
    expect(await poll(DEVICE_NAME)).toEqual([]);
    expect(queries().host).toBe(2);

    // More sessions than are read at once.
    HostLogSessionService.forgetHostsWithSessions();
    forgetQueries();
    sessions = Array.from(
      { length: HOSTS_WITH_SESSIONS_MAX_SESSIONS + 1 },
      (): HostLogSession => {
        return session({
          status: HostLogSessionStatus.Collecting,
          hostId: ObjectID.generate(),
        });
      },
    );

    expect(await poll(DEVICE_NAME)).toEqual([]);
    expect(queries().host).toBe(1);

    // A session whose device was not read with it.
    HostLogSessionService.forgetHostsWithSessions();
    forgetQueries();
    const unread: HostLogSession = session({
      status: HostLogSessionStatus.Requested,
      hostId: ObjectID.generate(),
    });
    delete unread.host;
    sessions = [unread];

    expect(await poll(DEVICE_NAME)).toEqual([]);
    expect(queries().host).toBe(1);
  });

  test("a read of the devices that fails is not kept, and the device is exchanged as it always was", async () => {
    const asked: HostLogSession = requested();
    sessions = [asked];
    let fails: boolean = true;

    jest
      .spyOn(HostLogSessionService, "findBy")
      .mockImplementation((async (args: { query: Record<string, unknown> }) => {
        if (fails && isDevicesRead(args)) {
          throw new Error("The database is not reachable.");
        }

        return matching(args.query);
      }) as never);

    expect(await poll(DEVICE_NAME)).toEqual([
      expect.objectContaining({ id: asked._id!.toString() }),
    ]);

    fails = false;
    forgetQueries();

    expect(await poll("store-0413-kiosk-01")).toEqual([]);
    expect(queries()).toEqual({ ...NONE, devicesWithSessions: 2 });
  });
});
