import IO, { Socket } from "../../../../Server/Infrastructure/SocketIO";
import Realtime from "../../../../Server/Utils/Realtime";
import RealtimeAccessChanges, {
  RealtimeAccessChangeKind,
} from "../../../../Server/Utils/Realtime/RealtimeAccessChanges";
import RealtimeJoinAccess, {
  RealtimeJoinDecision,
  RealtimeJoinRefusal,
} from "../../../../Server/Utils/Realtime/RealtimeJoinAccess";
import RealtimeReaders, {
  RealtimeReaderIdentity,
} from "../../../../Server/Utils/Realtime/RealtimeReaders";
import {
  RealtimeReadAccess,
  RealtimeReader,
} from "../../../../Server/Utils/Realtime/RealtimeReadAccess";
import RealtimeSessions, {
  RealtimeSocketSession,
} from "../../../../Server/Utils/Realtime/RealtimeSessions";
import {
  PostmortemDocumentAccess,
  PostmortemDocumentKnownState,
  PostmortemDocumentMembership,
  PostmortemDocumentOpening,
  PostmortemDocumentOutgoingEvent,
  PostmortemDocumentRealtimeHandler,
  PostmortemDocumentRefusedException,
  PostmortemDocumentSocket,
} from "../../../../Server/Utils/Realtime/PostmortemDocumentRealtime";
import { AwarenessPerson } from "../../../../Server/Utils/Realtime/PostmortemAwareness";
import logger from "../../../../Server/Utils/Logger";
import DatabaseCommonInteractionProps from "../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import EventName from "../../../../Types/Realtime/EventName";
import {
  PostmortemDocumentEvent,
  PostmortemDocumentEventKind,
  PostmortemDocumentJoinAnswer,
  PostmortemDocumentRefusal,
  PostmortemDocumentUpdateAnswer,
} from "../../../../Types/Realtime/PostmortemDocumentMessages";
import UserType from "../../../../Types/UserType";
import { base64ToBytes } from "../../../../Utils/CollaborativeDocument/DocumentYjs";
import RealtimeUtil from "../../../../Utils/Realtime";
import {
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import * as Y from "yjs";

/*
 * THE POSTMORTEM DOCUMENT CHANNEL ON THE SERVER'S SOCKETS (#12071).
 *
 * Realtime holds the sockets; what it asks of the postmortems written
 * together (PostmortemCollaboration) is stood in for here, so what is under
 * test is Realtime's own part:
 *
 *   - a join is read first, then asked as a model's room is
 *     (RealtimeJoinAccess), each refusal answered as the page understands
 *     it, then as the incident's own read; an allowed page joins the
 *     document's room with its session kept, and is told what it is missing
 *     and whether it may edit;
 *   - an edit is taken only from a page in the room that joined to edit and
 *     whose person still may, and a refusal of the document is answered as
 *     itself;
 *   - a cursor goes on only from a page in the room; a page that leaves, or
 *     goes, takes its place with it;
 *   - what leaves for a room reaches the sockets in it whose person may read
 *     the incident now - never the one it came from.
 *
 * Every answer goes back through the acknowledgement, once.
 */

jest.mock("../../../../Server/Infrastructure/SocketIO", () => {
  return {
    __esModule: true,
    default: {
      getSocketServer: jest.fn(),
    },
  };
});

const TENANT_ID: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const INCIDENT_ID: string = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
const ALICE: string = "a1111111-1111-4111-8111-11111111111a";
const BOB: string = "b2222222-2222-4222-8222-22222222222b";
const SESSION_ID: string = "ffffffff-ffff-4fff-8fff-ffffffffffff";

const ROOM_ID: string = RealtimeUtil.getPostmortemDocumentRoomId(
  TENANT_ID,
  INCIDENT_ID,
);

const ALICE_PERSON: AwarenessPerson = {
  id: ALICE,
  name: "Alice Example",
  color: "#2563eb",
};

type Listener = (...args: Array<unknown>) => unknown;

let nextSocketId: number = 1;

// Just enough of a server-side socket.io Socket.
class FakeServerSocket {
  public id: string;
  public handshake: { headers: Record<string, string | undefined> } = {
    headers: {},
  };
  public connected: boolean = true;
  public rooms: Set<string>;
  public data: unknown = undefined;
  public emitted: Array<{ event: string; data: unknown }> = [];
  public listeners: Map<string, Array<Listener>> = new Map<
    string,
    Array<Listener>
  >();
  // Called as the socket joins a room: for a session ending right then.
  public onJoin: (() => void) | null = null;

  public constructor() {
    this.id = `socket-${nextSocketId++}`;
    this.rooms = new Set<string>([this.id]);
  }

  public on(event: string, listener: Listener): FakeServerSocket {
    const existing: Array<Listener> = this.listeners.get(event) || [];
    existing.push(listener);
    this.listeners.set(event, existing);
    return this;
  }

  public listener(event: string): Listener | undefined {
    return (this.listeners.get(event) || [])[0];
  }

  public emit(event: string, data: unknown): boolean {
    this.emitted.push({ event: event, data: data });
    return true;
  }

  public async join(roomId: string): Promise<void> {
    this.rooms.add(roomId);

    if (this.onJoin) {
      this.onJoin();
    }
  }

  public async leave(roomId: string): Promise<void> {
    this.rooms.delete(roomId);
  }

  public asSocket(): Socket {
    return this as unknown as Socket;
  }
}

/*
 * socket.io's server, as far as Realtime uses it: connections, this server's
 * sockets by room, and `to(...).emit`. Every socket is in a room named after
 * its own id.
 */
class FakeSocketServer {
  public sockets: Array<FakeServerSocket> = [];
  public received: Map<string, Array<{ event: string; payload: JSONObject }>> =
    new Map<string, Array<{ event: string; payload: JSONObject }>>();
  public connectionListener: ((socket: Socket) => void) | null = null;

  public on(event: string, listener: (socket: Socket) => void): void {
    if (event === "connection") {
      this.connectionListener = listener;
    }
  }

  public get local(): this {
    return this;
  }

  public in(rooms: string | Array<string>): {
    fetchSockets: () => Promise<Array<FakeServerSocket>>;
  } {
    const wanted: Array<string> = Array.isArray(rooms) ? rooms : [rooms];

    return {
      fetchSockets: async (): Promise<Array<FakeServerSocket>> => {
        return this.sockets.filter((socket: FakeServerSocket): boolean => {
          return wanted.some((room: string): boolean => {
            return socket.rooms.has(room);
          });
        });
      },
    };
  }

  public to(target: string | Array<string>): {
    emit: (event: string, payload: JSONObject) => void;
  } {
    const targets: Array<string> = Array.isArray(target) ? target : [target];

    return {
      emit: (event: string, payload: JSONObject): void => {
        for (const socket of this.sockets) {
          if (
            targets.length === 0 ||
            targets.some((room: string): boolean => {
              return socket.rooms.has(room);
            })
          ) {
            const list: Array<{ event: string; payload: JSONObject }> =
              this.received.get(socket.id) || [];
            list.push({ event: event, payload: payload });
            this.received.set(socket.id, list);
          }
        }
      },
    };
  }

  public heardBy(socket: FakeServerSocket): Array<PostmortemDocumentEvent> {
    return (this.received.get(socket.id) || []).map(
      (received: { event: string; payload: JSONObject }) => {
        expect(received.event).toBe(ROOM_ID);
        return received.payload as unknown as PostmortemDocumentEvent;
      },
    );
  }
}

// What the server held of a document as a page joined: here, nothing.
const KNOWN: PostmortemDocumentKnownState = {
  stateVector: new Uint8Array([0]),
  deleted: new Map<number, Array<number>>(),
};

// What Realtime asks of the postmortems written together, stood in for.
class FakeDocuments implements PostmortemDocumentRealtimeHandler {
  public access: PostmortemDocumentAccess = { canRead: true, canEdit: true };
  public mayEdit: boolean = true;
  public opening: PostmortemDocumentOpening | null = {
    update: new Uint8Array([1, 2, 3]),
    stateVector: new Uint8Array([4, 5]),
    mergedUpdate: null,
    known: KNOWN,
  };
  public readAccess: RealtimeReadAccess;
  public memberships: WeakMap<
    PostmortemDocumentSocket,
    Map<string, PostmortemDocumentMembership>
  > = new WeakMap<
    PostmortemDocumentSocket,
    Map<string, PostmortemDocumentMembership>
  >();
  public decisions: Array<{
    identity: RealtimeReaderIdentity;
    tenantId: string;
    incidentId: string;
  }> = [];
  public editChecks: number = 0;
  public openings: Array<{ incidentId: string; stateVector: Uint8Array }> = [];
  public edits: Array<{
    socketId: string;
    membership: PostmortemDocumentMembership;
    update: Uint8Array;
    userId: string;
  }> = [];
  public editFailure: unknown = null;
  public awarenessFailure: unknown = null;
  public cursors: Array<{
    socketId: string;
    membership: PostmortemDocumentMembership;
    update: Uint8Array;
  }> = [];
  public queued: Array<{
    tenantId: string;
    incidentId: string;
    event: PostmortemDocumentOutgoingEvent;
  }> = [];
  public removed: Array<{ socketId: string; roomId: string }> = [];
  public onDecide: (() => void) | null = null;
  public decideFailure: unknown = null;
  // Called as the document is read for a page: for what happens meanwhile.
  public onOpen: (() => Promise<void>) | null = null;
  public openFailure: unknown = null;

  public constructor(readAccess: RealtimeReadAccess) {
    this.readAccess = readAccess;
  }

  public getIncidentReadAccess(): RealtimeReadAccess {
    return this.readAccess;
  }

  public async decideAccess(data: {
    identity: RealtimeReaderIdentity;
    tenantId: string;
    incidentId: string;
  }): Promise<PostmortemDocumentAccess> {
    this.decisions.push(data);

    if (this.onDecide) {
      this.onDecide();
    }

    if (this.decideFailure) {
      throw this.decideFailure;
    }

    return this.access;
  }

  public async canEditPostmortem(): Promise<boolean> {
    this.editChecks++;
    return this.mayEdit;
  }

  public async describePerson(userId: string): Promise<AwarenessPerson> {
    return { ...ALICE_PERSON, id: userId };
  }

  public async openForPage(data: {
    incidentId: string;
    stateVector: Uint8Array;
  }): Promise<PostmortemDocumentOpening | null> {
    this.openings.push(data);

    if (this.onOpen) {
      await this.onOpen();
    }

    if (this.openFailure) {
      throw this.openFailure;
    }

    return this.opening;
  }

  public getMembership(
    socket: PostmortemDocumentSocket,
    roomId: string,
  ): PostmortemDocumentMembership | null {
    return this.memberships.get(socket)?.get(roomId) || null;
  }

  public getMemberships(
    socket: PostmortemDocumentSocket,
  ): Array<PostmortemDocumentMembership> {
    return Array.from(this.memberships.get(socket)?.values() || []);
  }

  public addMembership(
    socket: PostmortemDocumentSocket,
    membership: PostmortemDocumentMembership,
  ): void {
    const rooms: Map<string, PostmortemDocumentMembership> =
      this.memberships.get(socket) ||
      new Map<string, PostmortemDocumentMembership>();
    rooms.set(membership.roomId, membership);
    this.memberships.set(socket, rooms);
  }

  public removeMembership(
    socket: PostmortemDocumentSocket,
    roomId: string,
  ): PostmortemDocumentMembership | null {
    const membership: PostmortemDocumentMembership | null = this.getMembership(
      socket,
      roomId,
    );
    this.memberships.get(socket)?.delete(roomId);
    this.removed.push({ socketId: socket.id, roomId: roomId });
    return membership;
  }

  public async applyEdit(data: {
    socketId: string;
    membership: PostmortemDocumentMembership;
    update: Uint8Array;
    userId: string;
  }): Promise<void> {
    if (this.editFailure) {
      throw this.editFailure;
    }

    this.edits.push(data);
  }

  public async applyAwareness(data: {
    socketId: string;
    membership: PostmortemDocumentMembership;
    update: Uint8Array;
  }): Promise<boolean> {
    if (this.awarenessFailure) {
      throw this.awarenessFailure;
    }

    this.cursors.push(data);
    return true;
  }

  public queueEvent(data: {
    tenantId: string;
    incidentId: string;
    event: PostmortemDocumentOutgoingEvent;
  }): void {
    this.queued.push(data);
  }
}

/*
 * The incident's read, as a test describes it: the people whose read finds
 * the incident.
 */
class FakeIncidentRead implements RealtimeReadAccess {
  public readers: Set<string> = new Set<string>();

  public async readsEveryRecord(): Promise<boolean> {
    return false;
  }

  public async getReadableIds(
    reader: RealtimeReader,
    modelIds: Array<ObjectID>,
  ): Promise<Array<string>> {
    if (!this.readers.has(reader.props.userId!.toString())) {
      return [];
    }

    return modelIds.map((modelId: ObjectID): string => {
      return modelId.toString();
    });
  }
}

const server: FakeSocketServer = new FakeSocketServer();
let incidentRead: FakeIncidentRead;
let documents: FakeDocuments;
let decide: SpyInstance<typeof RealtimeJoinAccess.decide>;

const sessionOf: (userId: string) => RealtimeSocketSession = (
  userId: string,
): RealtimeSocketSession => {
  return {
    userId: userId,
    isMasterAdmin: false,
    sessionId: SESSION_ID,
    expiresAtMs: Date.now() + 15 * 60 * 1000,
  };
};

const allowedAs: (userId: string) => RealtimeJoinDecision = (
  userId: string,
): RealtimeJoinDecision => {
  return {
    allowed: true,
    session: sessionOf(userId),
    issuedAtMs: Date.now() - 1000,
    tenantPermission: null,
  };
};

const JOIN: JSONObject = {
  tenantId: TENANT_ID,
  incidentId: INCIDENT_ID,
  stateVector: "AQI=",
};

// The answers a page's acknowledgement was called with.
const acknowledgement: () => {
  answers: Array<unknown>;
  answer: (reply: unknown) => void;
} = (): { answers: Array<unknown>; answer: (reply: unknown) => void } => {
  const answers: Array<unknown> = [];

  return {
    answers: answers,
    answer: (reply: unknown): void => {
      answers.push(reply);
    },
  };
};

const join: (
  socket: FakeServerSocket,
  data?: unknown,
) => Promise<{
  result: PostmortemDocumentJoinAnswer;
  answers: Array<unknown>;
}> = async (
  socket: FakeServerSocket,
  data: unknown = JOIN,
): Promise<{
  result: PostmortemDocumentJoinAnswer;
  answers: Array<unknown>;
}> => {
  const ack: { answers: Array<unknown>; answer: (reply: unknown) => void } =
    acknowledgement();
  const result: PostmortemDocumentJoinAnswer =
    await Realtime.handleJoinPostmortemDocument(
      socket.asSocket(),
      data,
      ack.answer,
    );

  return { result: result, answers: ack.answers };
};

const edit: (
  socket: FakeServerSocket,
  data?: unknown,
) => Promise<{
  result: PostmortemDocumentUpdateAnswer;
  answers: Array<unknown>;
}> = async (
  socket: FakeServerSocket,
  data: unknown = {
    tenantId: TENANT_ID,
    incidentId: INCIDENT_ID,
    update: "AAAA",
  },
): Promise<{
  result: PostmortemDocumentUpdateAnswer;
  answers: Array<unknown>;
}> => {
  const ack: { answers: Array<unknown>; answer: (reply: unknown) => void } =
    acknowledgement();
  const result: PostmortemDocumentUpdateAnswer =
    await Realtime.handlePostmortemDocumentUpdate(
      socket.asSocket(),
      data,
      ack.answer,
    );

  return { result: result, answers: ack.answers };
};

// A socket of the person's that joined the postmortem.
const joined: (userId?: string) => Promise<FakeServerSocket> = async (
  userId: string = ALICE,
): Promise<FakeServerSocket> => {
  const socket: FakeServerSocket = new FakeServerSocket();
  server.sockets.push(socket);
  decide.mockResolvedValueOnce(allowedAs(userId));

  const { result } = await join(socket);
  expect(result.isJoined).toBe(true);

  return socket;
};

beforeAll(async () => {
  (IO.getSocketServer as unknown as jest.Mock).mockReturnValue(server);
  await Realtime.init();

  // There is no Valkey here: the server stops trying to listen to it.
  await RealtimeAccessChanges.stopListening();
});

beforeEach(() => {
  server.sockets = [];
  server.received = new Map<
    string,
    Array<{ event: string; payload: JSONObject }>
  >();
  RealtimeSessions.clear();
  RealtimeReaders.clear();

  incidentRead = new FakeIncidentRead();
  incidentRead.readers = new Set<string>([ALICE]);
  documents = new FakeDocuments(incidentRead);
  Realtime.setPostmortemDocuments(documents);

  for (const level of ["debug", "info", "warn", "error"] as const) {
    jest.spyOn(logger, level).mockImplementation((() => {
      return undefined;
    }) as never);
  }

  decide = jest
    .spyOn(RealtimeJoinAccess, "decide")
    .mockResolvedValue(allowedAs(ALICE));

  // The people of the project, as a delivery builds their readers.
  jest
    .spyOn(RealtimeReaders, "buildProps")
    .mockImplementation(
      async (
        identity: RealtimeReaderIdentity,
        projectId: string,
      ): Promise<DatabaseCommonInteractionProps | null> => {
        return {
          userId: new ObjectID(identity.userId),
          userType: UserType.User,
          tenantId: new ObjectID(projectId),
        };
      },
    );
});

afterEach(() => {
  jest.restoreAllMocks();
  RealtimeSessions.clear();
});

describe("joining a postmortem's document", () => {
  test("anything that is no join is refused as an invalid request, before anyone is asked", async () => {
    for (const data of [
      null,
      "join",
      {},
      { tenantId: TENANT_ID, incidentId: INCIDENT_ID },
      { tenantId: "not-an-id", incidentId: INCIDENT_ID, stateVector: "" },
      { tenantId: TENANT_ID, incidentId: INCIDENT_ID, stateVector: "@@@" },
    ]) {
      const socket: FakeServerSocket = new FakeServerSocket();
      const { result, answers } = await join(socket, data);

      expect(result).toEqual({
        isJoined: false,
        refusal: PostmortemDocumentRefusal.InvalidRequest,
      });
      expect(answers).toEqual([result]);
      expect(socket.rooms.has(ROOM_ID)).toBe(false);
    }

    expect(decide).not.toHaveBeenCalled();
    expect(documents.decisions).toEqual([]);
  });

  test("an allowed page joins the room, with its session kept, and is told what it is missing", async () => {
    const socket: FakeServerSocket = new FakeServerSocket();

    const { result, answers } = await join(socket, {
      ...JOIN,
      tenantId: TENANT_ID.toUpperCase(),
      incidentId: INCIDENT_ID.toUpperCase(),
    });

    expect(result).toEqual({
      isJoined: true,
      canEdit: true,
      update: "AQID",
      stateVector: "BAU=",
    });
    expect(answers).toEqual([result]);
    expect(socket.rooms.has(ROOM_ID)).toBe(true);

    // Asked as a model's room is, in its project, then as the incident's read.
    expect(decide).toHaveBeenCalledWith(socket, TENANT_ID);
    expect(documents.decisions).toEqual([
      {
        identity: { userId: ALICE, isMasterAdmin: false },
        tenantId: TENANT_ID,
        incidentId: INCIDENT_ID,
      },
    ]);

    // The page's state vector, decoded, for what it is missing.
    expect(documents.openings).toHaveLength(1);
    expect(Array.from(documents.openings[0]!.stateVector)).toEqual([1, 2]);

    /*
     * Its place in the room, as the person it is, with what the server held
     * as it joined: what its edits are told from no edit by (#12174).
     */
    const membership: PostmortemDocumentMembership | null =
      documents.getMembership(socket, ROOM_ID);
    expect(membership).toEqual({
      tenantId: TENANT_ID,
      incidentId: INCIDENT_ID,
      roomId: ROOM_ID,
      canEdit: true,
      person: ALICE_PERSON,
      awarenessClients: new Map<number, number>(),
      known: KNOWN,
    });
    expect(membership!.known).toBe(KNOWN);

    // Its session is the one it hears with from now on.
    expect(RealtimeSessions.getSession(socket)?.userId).toBe(ALICE);
  });

  test("a page whose person may only read joins read-only", async () => {
    documents.access = { canRead: true, canEdit: false };

    const { result } = await join(new FakeServerSocket());

    expect(result).toEqual({
      isJoined: true,
      canEdit: false,
      update: "AQID",
      stateVector: "BAU=",
    });
  });

  test("the pages already in hear what a note written elsewhere changed as it opened - all but this one", async () => {
    documents.opening = {
      update: new Uint8Array([1]),
      stateVector: new Uint8Array([2]),
      mergedUpdate: new Uint8Array([9, 9]),
      known: KNOWN,
    };
    const socket: FakeServerSocket = new FakeServerSocket();

    await join(socket);

    expect(documents.queued).toEqual([
      {
        tenantId: TENANT_ID,
        incidentId: INCIDENT_ID,
        event: {
          kind: PostmortemDocumentEventKind.Update,
          update: new Uint8Array([9, 9]),
          exceptSocketId: socket.id,
        },
      },
    ]);
  });

  test("a session that cannot be used, or a project's SSO not met, or no access: refused as each", async () => {
    const cases: Array<[RealtimeJoinRefusal, PostmortemDocumentRefusal]> = [
      [
        RealtimeJoinRefusal.AuthenticationRequired,
        PostmortemDocumentRefusal.AuthenticationRequired,
      ],
      [RealtimeJoinRefusal.SsoRequired, PostmortemDocumentRefusal.SsoRequired],
      [
        RealtimeJoinRefusal.NotAuthorized,
        PostmortemDocumentRefusal.NotAuthorized,
      ],
    ];

    for (const [joinRefusal, refusal] of cases) {
      decide.mockResolvedValueOnce({ allowed: false, refusal: joinRefusal });
      const socket: FakeServerSocket = new FakeServerSocket();

      const { result, answers } = await join(socket);

      expect(result).toEqual({ isJoined: false, refusal: refusal });
      expect(answers).toEqual([result]);
      expect(socket.rooms.has(ROOM_ID)).toBe(false);
      expect(RealtimeSessions.getSession(socket)).toBeNull();
    }

    expect(documents.decisions).toEqual([]);
    expect(documents.openings).toEqual([]);
  });

  test("a socket whose session ended joins nothing more", async () => {
    const socket: FakeServerSocket = new FakeServerSocket();
    socket.data = { realtimeSessionEnded: true };

    const { result } = await join(socket);

    expect(result).toEqual({
      isJoined: false,
      refusal: PostmortemDocumentRefusal.AuthenticationRequired,
    });
    expect(decide).not.toHaveBeenCalled();
  });

  test("someone who may not read the incident - a private one, a blocked label - is refused, and opens nothing", async () => {
    documents.access = { canRead: false, canEdit: false };
    const socket: FakeServerSocket = new FakeServerSocket();

    const { result } = await join(socket);

    expect(result).toEqual({
      isJoined: false,
      refusal: PostmortemDocumentRefusal.NotAuthorized,
    });
    expect(documents.openings).toEqual([]);
    expect(socket.rooms.has(ROOM_ID)).toBe(false);
  });

  test("an incident that is gone is not authorized", async () => {
    documents.opening = null;
    const socket: FakeServerSocket = new FakeServerSocket();

    const { result } = await join(socket);

    expect(result).toEqual({
      isJoined: false,
      refusal: PostmortemDocumentRefusal.NotAuthorized,
    });
    expect(socket.rooms.has(ROOM_ID)).toBe(false);
  });

  test("a session that ends while the join is decided is never kept", async () => {
    const socket: FakeServerSocket = new FakeServerSocket();
    documents.onDecide = (): void => {
      RealtimeSessions.end(socket);
    };

    const { result } = await join(socket);

    expect(result).toEqual({
      isJoined: false,
      refusal: PostmortemDocumentRefusal.AuthenticationRequired,
    });
    expect(socket.rooms.has(ROOM_ID)).toBe(false);
    expect(documents.getMembership(socket, ROOM_ID)).toBeNull();
  });

  test("a session ended elsewhere before its token was issued is refused", async () => {
    jest.spyOn(RealtimeSessions, "wasEnded").mockReturnValue(true);
    const socket: FakeServerSocket = new FakeServerSocket();

    const { result } = await join(socket);

    expect(result).toEqual({
      isJoined: false,
      refusal: PostmortemDocumentRefusal.AuthenticationRequired,
    });
    expect(socket.rooms.has(ROOM_ID)).toBe(false);
  });

  test("a session that ends as the socket joins the room leaves it again", async () => {
    const socket: FakeServerSocket = new FakeServerSocket();
    socket.onJoin = (): void => {
      RealtimeSessions.end(socket);
    };

    const { result } = await join(socket);

    expect(result).toEqual({
      isJoined: false,
      refusal: PostmortemDocumentRefusal.AuthenticationRequired,
    });
    expect(socket.rooms.has(ROOM_ID)).toBe(false);
    expect(documents.getMembership(socket, ROOM_ID)).toBeNull();
  });

  test("something failing on the server is answered as a failure, so the page tries again", async () => {
    documents.decideFailure = new Error("The database went away.");

    const { result, answers } = await join(new FakeServerSocket());

    expect(result).toEqual({
      isJoined: false,
      refusal: PostmortemDocumentRefusal.Failed,
    });
    expect(answers).toHaveLength(1);
    expect(logger.error).toHaveBeenCalled();
  });

  test("before the postmortems written together have loaded, a join is answered as a failure", async () => {
    Realtime.setPostmortemDocuments(
      null as unknown as PostmortemDocumentRealtimeHandler,
    );

    const { result } = await join(new FakeServerSocket());

    expect(result).toEqual({
      isJoined: false,
      refusal: PostmortemDocumentRefusal.Failed,
    });
  });

  test("a page that asked for no acknowledgement is answered all the same, without one", async () => {
    const result: PostmortemDocumentJoinAnswer =
      await Realtime.handleJoinPostmortemDocument(
        new FakeServerSocket().asSocket(),
        JOIN,
        undefined,
      );

    expect(result.isJoined).toBe(true);
  });
});

describe("a page joining while others type (#12169)", () => {
  test("is in the room, and named to the other App servers as listening there, before the document is read", async () => {
    const socket: FakeServerSocket = new FakeServerSocket();
    server.sockets.push(socket);

    let wasInRoomAsRead: boolean = false;
    let namedToOthers: Array<{ id: string; rooms: Array<string> }> = [];

    documents.onOpen = async (): Promise<void> => {
      wasInRoomAsRead = socket.rooms.has(ROOM_ID);

      // Another App server asks who listens in the room, as its delivery does.
      await Realtime.answerListenersRequest(
        { roomIds: [ROOM_ID] },
        (listeners: Array<{ id: string; rooms: Array<string> }>): void => {
          namedToOthers = listeners;
        },
      );
    };

    const { result } = await join(socket);

    expect(result.isJoined).toBe(true);
    expect(wasInRoomAsRead).toBe(true);
    expect(
      namedToOthers.map((listener: { id: string }): string => {
        return listener.id;
      }),
    ).toEqual([socket.id]);
    expect(namedToOthers[0]!.rooms).toEqual([ROOM_ID]);
  });

  test("an edit kept just after the document is read reaches the page, which then holds every edit without joining again", async () => {
    // The postmortem as it is kept when the page's join reads it.
    const writer: Y.Doc = new Y.Doc();
    writer.clientID = 7;
    writer.getText("t").insert(0, "Hello");
    const kept: Uint8Array = Y.encodeStateAsUpdate(writer);
    const keptVector: Uint8Array = Y.encodeStateVector(writer);

    // Someone, on this App server or another, types on just after the read.
    writer.getText("t").insert(5, ", world");
    const typedOn: Uint8Array = Y.encodeStateAsUpdate(writer, keptVector);

    documents.opening = {
      update: kept,
      stateVector: keptVector,
      mergedUpdate: null,
      known: KNOWN,
    };

    const socket: FakeServerSocket = new FakeServerSocket();
    server.sockets.push(socket);

    documents.onOpen = async (): Promise<void> => {
      await Realtime.deliverPostmortemDocumentEvents({
        tenantId: TENANT_ID,
        incidentId: INCIDENT_ID,
        roomId: ROOM_ID,
        events: [
          {
            kind: PostmortemDocumentEventKind.Update,
            update: typedOn,
            exceptSocketId: null,
          },
        ],
      });
    };

    const { result } = await join(socket);
    expect(result.isJoined).toBe(true);

    // The page heard the edit before its answer: it waits for what it builds on...
    const page: Y.Doc = new Y.Doc();
    const heard: Array<PostmortemDocumentEvent> = server.heardBy(socket);

    expect(heard).toHaveLength(1);
    Y.applyUpdate(page, base64ToBytes(heard[0]!.update));
    expect(page.getText("t").toString()).toBe("");

    // ...which the answer brings: every edit, with no join again.
    Y.applyUpdate(
      page,
      base64ToBytes((result as unknown as { update: string }).update),
    );
    expect(page.getText("t").toString()).toBe("Hello, world");
  });

  test("a join that is not kept has left the room by the time it is answered", async () => {
    documents.opening = null;
    const socket: FakeServerSocket = new FakeServerSocket();
    const inRoomWhenAnswered: Array<boolean> = [];

    await Realtime.handleJoinPostmortemDocument(
      socket.asSocket(),
      JOIN,
      (): void => {
        inRoomWhenAnswered.push(socket.rooms.has(ROOM_ID));
      },
    );

    expect(inRoomWhenAnswered).toEqual([false]);
  });

  test("a page already in the room keeps its place when joining again finds no document", async () => {
    const socket: FakeServerSocket = await joined();
    documents.opening = null;

    const { result } = await join(socket);

    expect(result).toEqual({
      isJoined: false,
      refusal: PostmortemDocumentRefusal.NotAuthorized,
    });
    // As the join found it: in the room it joined before.
    expect(socket.rooms.has(ROOM_ID)).toBe(true);
  });

  test("a document that cannot be read is answered as a failure, so the page tries again, and the room is left", async () => {
    documents.openFailure = new Error("The database went away.");
    const socket: FakeServerSocket = new FakeServerSocket();

    const { result, answers } = await join(socket);

    expect(result).toEqual({
      isJoined: false,
      refusal: PostmortemDocumentRefusal.Failed,
    });
    expect(answers).toEqual([result]);
    expect(socket.rooms.has(ROOM_ID)).toBe(false);
    expect(documents.getMembership(socket, ROOM_ID)).toBeNull();
    expect(logger.error).toHaveBeenCalled();
  });

  test("a session that ends while the document is read is never kept, and leaves the room", async () => {
    const socket: FakeServerSocket = new FakeServerSocket();
    documents.onOpen = async (): Promise<void> => {
      RealtimeSessions.end(socket);
    };

    const { result } = await join(socket);

    expect(result).toEqual({
      isJoined: false,
      refusal: PostmortemDocumentRefusal.AuthenticationRequired,
    });
    expect(socket.rooms.has(ROOM_ID)).toBe(false);
    expect(documents.getMembership(socket, ROOM_ID)).toBeNull();
  });
});

describe("an edit from a page", () => {
  test("of a page that joined to edit, whose person still may: kept, as its person, and saved", async () => {
    const socket: FakeServerSocket = await joined();

    const { result, answers } = await edit(socket, {
      tenantId: TENANT_ID.toUpperCase(),
      incidentId: INCIDENT_ID,
      update: "AQIDBA==",
    });

    expect(result).toEqual({ isSaved: true });
    expect(answers).toEqual([result]);
    expect(documents.editChecks).toBe(1);
    expect(documents.edits).toHaveLength(1);
    expect(documents.edits[0]!.socketId).toBe(socket.id);
    expect(documents.edits[0]!.userId).toBe(ALICE);
    expect(documents.edits[0]!.membership).toBe(
      documents.getMembership(socket, ROOM_ID),
    );
    expect(Array.from(documents.edits[0]!.update)).toEqual([1, 2, 3, 4]);
  });

  test("that is no edit is refused as an invalid request", async () => {
    const socket: FakeServerSocket = await joined();

    for (const data of [
      null,
      { tenantId: TENANT_ID, incidentId: INCIDENT_ID },
      { tenantId: TENANT_ID, incidentId: INCIDENT_ID, update: "" },
      { tenantId: TENANT_ID, incidentId: "nope", update: "AAAA" },
    ]) {
      const { result, answers } = await edit(socket, data);

      expect(result).toEqual({
        isSaved: false,
        refusal: PostmortemDocumentRefusal.InvalidRequest,
      });
      expect(answers).toEqual([result]);
    }

    expect(documents.edits).toEqual([]);
  });

  test("of a socket not in the room is refused as not joined", async () => {
    const socket: FakeServerSocket = new FakeServerSocket();

    await expect(edit(socket)).resolves.toMatchObject({
      result: { isSaved: false, refusal: PostmortemDocumentRefusal.NotJoined },
    });
    expect(documents.edits).toEqual([]);
  });

  test("of a socket that left the room is refused as not joined", async () => {
    const socket: FakeServerSocket = await joined();
    await socket.leave(ROOM_ID);

    await expect(edit(socket)).resolves.toMatchObject({
      result: { isSaved: false, refusal: PostmortemDocumentRefusal.NotJoined },
    });
  });

  test("of a socket in the room's name but with no place in it is refused as not joined", async () => {
    const socket: FakeServerSocket = new FakeServerSocket();
    socket.rooms.add(ROOM_ID);

    await expect(edit(socket)).resolves.toMatchObject({
      result: { isSaved: false, refusal: PostmortemDocumentRefusal.NotJoined },
    });
  });

  test("of another postmortem than the one joined is refused as not joined", async () => {
    const socket: FakeServerSocket = await joined();

    await expect(
      edit(socket, {
        tenantId: TENANT_ID,
        incidentId: "cccccccc-cccc-4ccc-8ccc-cccccccccccc",
        update: "AAAA",
      }),
    ).resolves.toMatchObject({
      result: { isSaved: false, refusal: PostmortemDocumentRefusal.NotJoined },
    });
  });

  test("of a page whose session ended or expired is refused: it signs in again", async () => {
    const ended: FakeServerSocket = await joined();
    ended.data = {
      ...(ended.data as Record<string, unknown>),
      realtimeSessionEnded: true,
    };

    const expired: FakeServerSocket = await joined();
    expired.data = {
      realtimeReader: {
        userId: ALICE,
        isMasterAdmin: false,
        expiresAtMs: Date.now() - 1,
      },
    };

    for (const socket of [ended, expired]) {
      await expect(edit(socket)).resolves.toMatchObject({
        result: {
          isSaved: false,
          refusal: PostmortemDocumentRefusal.AuthenticationRequired,
        },
      });
    }

    expect(documents.edits).toEqual([]);
  });

  test("of a page that joined read-only is refused as read-only, without asking again", async () => {
    documents.access = { canRead: true, canEdit: false };
    const socket: FakeServerSocket = await joined();

    await expect(edit(socket)).resolves.toMatchObject({
      result: { isSaved: false, refusal: PostmortemDocumentRefusal.ReadOnly },
    });
    expect(documents.editChecks).toBe(0);
    expect(documents.edits).toEqual([]);
  });

  test("of a person who may no longer edit is refused as read-only, and their place is read-only from then on", async () => {
    const socket: FakeServerSocket = await joined();
    documents.mayEdit = false;

    await expect(edit(socket)).resolves.toMatchObject({
      result: { isSaved: false, refusal: PostmortemDocumentRefusal.ReadOnly },
    });
    expect(documents.getMembership(socket, ROOM_ID)!.canEdit).toBe(false);

    // The next is refused without asking again.
    await edit(socket);
    expect(documents.editChecks).toBe(1);
    expect(documents.edits).toEqual([]);
  });

  test("refused by the document: answered with the document's own refusal", async () => {
    const socket: FakeServerSocket = await joined();

    for (const refusal of [
      PostmortemDocumentRefusal.TooLarge,
      PostmortemDocumentRefusal.InvalidRequest,
      PostmortemDocumentRefusal.NotJoined,
    ]) {
      documents.editFailure = new PostmortemDocumentRefusedException(
        refusal,
        "Refused.",
      );

      await expect(edit(socket)).resolves.toMatchObject({
        result: { isSaved: false, refusal: refusal },
      });
    }

    expect(logger.error).not.toHaveBeenCalled();
  });

  test("something failing on the server is answered as a failure, and logged", async () => {
    const socket: FakeServerSocket = await joined();
    documents.editFailure = new Error("The database went away.");

    await expect(edit(socket)).resolves.toMatchObject({
      result: { isSaved: false, refusal: PostmortemDocumentRefusal.Failed },
    });
    expect(logger.error).toHaveBeenCalled();
  });

  test("before the postmortems written together have loaded, nobody has joined", async () => {
    const socket: FakeServerSocket = await joined();
    Realtime.setPostmortemDocuments(
      null as unknown as PostmortemDocumentRealtimeHandler,
    );

    await expect(edit(socket)).resolves.toMatchObject({
      result: { isSaved: false, refusal: PostmortemDocumentRefusal.NotJoined },
    });
  });
});

describe("a cursor from a page", () => {
  const AWARENESS: JSONObject = {
    tenantId: TENANT_ID,
    incidentId: INCIDENT_ID,
    update: "AQID",
  };

  test("of a page in the room goes on, decoded, from its place", async () => {
    const socket: FakeServerSocket = await joined();

    await Realtime.handlePostmortemDocumentAwareness(
      socket.asSocket(),
      AWARENESS,
    );

    expect(documents.cursors).toHaveLength(1);
    expect(documents.cursors[0]!.socketId).toBe(socket.id);
    expect(documents.cursors[0]!.membership).toBe(
      documents.getMembership(socket, ROOM_ID),
    );
    expect(Array.from(documents.cursors[0]!.update)).toEqual([1, 2, 3]);
  });

  test("of a read-only page goes on too: everyone shows where they are", async () => {
    documents.access = { canRead: true, canEdit: false };
    const socket: FakeServerSocket = await joined();

    await Realtime.handlePostmortemDocumentAwareness(
      socket.asSocket(),
      AWARENESS,
    );

    expect(documents.cursors).toHaveLength(1);
  });

  test("that is no cursor, from a page not in the room, or whose session ended, goes nowhere", async () => {
    const socket: FakeServerSocket = await joined();
    const outsider: FakeServerSocket = new FakeServerSocket();
    const ended: FakeServerSocket = await joined();
    ended.data = { realtimeSessionEnded: true };

    await Realtime.handlePostmortemDocumentAwareness(socket.asSocket(), {
      ...AWARENESS,
      update: "not base64",
    });
    await Realtime.handlePostmortemDocumentAwareness(socket.asSocket(), {
      ...AWARENESS,
      update: Buffer.alloc(64 * 1024 + 1).toString("base64"),
    });
    await Realtime.handlePostmortemDocumentAwareness(
      outsider.asSocket(),
      AWARENESS,
    );
    await Realtime.handlePostmortemDocumentAwareness(
      ended.asSocket(),
      AWARENESS,
    );

    expect(documents.cursors).toEqual([]);
  });

  test("an unexpected failure in applyAwareness is logged and never rejects unhandled", async () => {
    const socket: FakeServerSocket = await joined();
    documents.awarenessFailure = new Error("Awareness store failed");

    await expect(
      Realtime.handlePostmortemDocumentAwareness(socket.asSocket(), AWARENESS),
    ).resolves.toBeUndefined();
    expect(logger.error).toHaveBeenCalledWith(documents.awarenessFailure, {
      projectId: TENANT_ID,
    });
  });
});

describe("leaving", () => {
  test("a page that closes the postmortem leaves its room, and its place goes", async () => {
    const socket: FakeServerSocket = await joined();

    await Realtime.handleLeavePostmortemDocument(socket.asSocket(), {
      tenantId: TENANT_ID.toUpperCase(),
      incidentId: INCIDENT_ID.toUpperCase(),
    });

    expect(socket.rooms.has(ROOM_ID)).toBe(false);
    expect(documents.removed).toEqual([
      { socketId: socket.id, roomId: ROOM_ID },
    ]);
    expect(documents.getMembership(socket, ROOM_ID)).toBeNull();
  });

  test("a leave that names no postmortem changes nothing", async () => {
    const socket: FakeServerSocket = await joined();

    await Realtime.handleLeavePostmortemDocument(socket.asSocket(), {
      tenantId: TENANT_ID,
    });

    expect(socket.rooms.has(ROOM_ID)).toBe(true);
    expect(documents.removed).toEqual([]);
  });

  test("a page that goes away leaves every postmortem it was in", async () => {
    const socket: FakeServerSocket = await joined();
    const otherRoom: string = RealtimeUtil.getPostmortemDocumentRoomId(
      TENANT_ID,
      "cccccccc-cccc-4ccc-8ccc-cccccccccccc",
    );
    documents.addMembership(socket, {
      ...documents.getMembership(socket, ROOM_ID)!,
      incidentId: "cccccccc-cccc-4ccc-8ccc-cccccccccccc",
      roomId: otherRoom,
    });

    Realtime.leaveEveryPostmortemDocument(socket.asSocket());

    expect(
      documents.removed
        .map((removed: { roomId: string }): string => {
          return removed.roomId;
        })
        .sort(),
    ).toEqual([ROOM_ID, otherRoom].sort());
    expect(documents.getMemberships(socket)).toEqual([]);
  });
});

describe("a page's socket", () => {
  test("hears the postmortem document's four events, and going away takes its cursors", async () => {
    const socket: FakeServerSocket = new FakeServerSocket();
    server.connectionListener!(socket.asSocket());

    for (const event of [
      EventName.JoinPostmortemDocument,
      EventName.PostmortemDocumentUpdate,
      EventName.PostmortemDocumentAwareness,
      EventName.LeavePostmortemDocument,
      "disconnecting",
    ]) {
      expect(socket.listener(event)).toBeDefined();
    }

    // A join through the socket is answered through its acknowledgement.
    const answers: Array<unknown> = [];
    socket.listener(EventName.JoinPostmortemDocument)!(
      JOIN,
      (reply: unknown): void => {
        answers.push(reply);
      },
    );

    for (let index: number = 0; index < 20 && answers.length === 0; index++) {
      await new Promise<void>((resolve: () => void): void => {
        setTimeout(resolve, 0);
      });
    }

    expect(answers).toEqual([
      { isJoined: true, canEdit: true, update: "AQID", stateVector: "BAU=" },
    ]);

    socket.listener("disconnecting")!();

    expect(documents.removed).toEqual([
      { socketId: socket.id, roomId: ROOM_ID },
    ]);
  });
});

describe("what leaves for a room", () => {
  // A socket in the room, of a person with a session.
  const listener: (userId: string) => FakeServerSocket = (
    userId: string,
  ): FakeServerSocket => {
    const socket: FakeServerSocket = new FakeServerSocket();
    socket.rooms.add(ROOM_ID);
    socket.data = {
      realtimeReader: {
        userId: userId,
        isMasterAdmin: false,
        expiresAtMs: Date.now() + 60 * 60 * 1000,
      },
    };
    server.sockets.push(socket);
    return socket;
  };

  const EDIT: PostmortemDocumentOutgoingEvent = {
    kind: PostmortemDocumentEventKind.Update,
    update: new Uint8Array([1, 2, 3]),
    exceptSocketId: null,
  };
  const CURSOR: PostmortemDocumentOutgoingEvent = {
    kind: PostmortemDocumentEventKind.Awareness,
    update: new Uint8Array([4, 5, 6]),
    exceptSocketId: null,
  };

  const deliver: (
    events: Array<PostmortemDocumentOutgoingEvent>,
  ) => Promise<void> = async (
    events: Array<PostmortemDocumentOutgoingEvent>,
  ): Promise<void> => {
    await Realtime.deliverPostmortemDocumentEvents({
      tenantId: TENANT_ID,
      incidentId: INCIDENT_ID,
      roomId: ROOM_ID,
      events: events,
    });
  };

  test("reaches the sockets in the room whose person may read the incident now, as base64, under the room's name", async () => {
    const alice: FakeServerSocket = listener(ALICE);
    const alicesOtherTab: FakeServerSocket = listener(ALICE);
    // Bob is in the room, but may not read the incident (any more).
    const bob: FakeServerSocket = listener(BOB);

    await deliver([EDIT, CURSOR]);

    const expected: Array<PostmortemDocumentEvent> = [
      { kind: PostmortemDocumentEventKind.Update, update: "AQID" },
      { kind: PostmortemDocumentEventKind.Awareness, update: "BAUG" },
    ];

    expect(server.heardBy(alice)).toEqual(expected);
    expect(server.heardBy(alicesOtherTab)).toEqual(expected);
    expect(server.heardBy(bob)).toEqual([]);
  });

  test("never back to the page it came from", async () => {
    const sender: FakeServerSocket = listener(ALICE);
    const other: FakeServerSocket = listener(ALICE);

    await deliver([
      { ...EDIT, exceptSocketId: sender.id },
      { ...CURSOR, exceptSocketId: sender.id },
      { ...EDIT, exceptSocketId: null },
    ]);

    expect(server.heardBy(sender)).toEqual([
      { kind: PostmortemDocumentEventKind.Update, update: "AQID" },
    ]);
    expect(server.heardBy(other)).toHaveLength(3);
  });

  test("not to a socket with no session, one whose session ended, or one outside the room", async () => {
    const alice: FakeServerSocket = listener(ALICE);

    const noSession: FakeServerSocket = listener(ALICE);
    noSession.data = {};

    const ended: FakeServerSocket = listener(ALICE);
    ended.data = {
      ...(ended.data as Record<string, unknown>),
      realtimeSessionEnded: true,
    };

    const expired: FakeServerSocket = listener(ALICE);
    expired.data = {
      realtimeReader: {
        userId: ALICE,
        isMasterAdmin: false,
        expiresAtMs: Date.now() - 1,
      },
    };

    const elsewhere: FakeServerSocket = listener(ALICE);
    elsewhere.rooms.delete(ROOM_ID);

    await deliver([EDIT]);

    expect(server.heardBy(alice)).toHaveLength(1);

    for (const socket of [noSession, ended, expired, elsewhere]) {
      expect(server.heardBy(socket)).toEqual([]);
    }
  });

  test("asks each person's read once, however many of their sockets listen", async () => {
    const reads: Array<string> = [];
    const read: (
      reader: RealtimeReader,
      modelIds: Array<ObjectID>,
    ) => Promise<Array<string>> =
      incidentRead.getReadableIds.bind(incidentRead);
    jest
      .spyOn(incidentRead, "getReadableIds")
      .mockImplementation(
        async (
          reader: RealtimeReader,
          modelIds: Array<ObjectID>,
        ): Promise<Array<string>> => {
          reads.push(reader.props.userId!.toString());
          return await read(reader, modelIds);
        },
      );

    listener(ALICE);
    listener(ALICE);
    listener(BOB);

    await deliver([EDIT]);

    expect(reads.sort()).toEqual([ALICE, BOB].sort());
  });

  test("asks each person's read once while their reader lives, however often the room delivers (#12169)", async () => {
    const reads: Array<string> = [];
    const read: (
      reader: RealtimeReader,
      modelIds: Array<ObjectID>,
    ) => Promise<Array<string>> =
      incidentRead.getReadableIds.bind(incidentRead);
    jest
      .spyOn(incidentRead, "getReadableIds")
      .mockImplementation(
        async (
          reader: RealtimeReader,
          modelIds: Array<ObjectID>,
        ): Promise<Array<string>> => {
          reads.push(reader.props.userId!.toString());
          return await read(reader, modelIds);
        },
      );

    const alice: FakeServerSocket = listener(ALICE);
    const bob: FakeServerSocket = listener(BOB);

    // A second of typing: 25 deliveries.
    for (let delivery: number = 0; delivery < 25; delivery++) {
      await deliver([EDIT]);
    }

    expect(reads.sort()).toEqual([ALICE, BOB].sort());
    expect(server.heardBy(alice)).toHaveLength(25);
    expect(server.heardBy(bob)).toEqual([]);
  });

  test("someone whose read stops finding the incident hears no more of it once their reader is 30 seconds old", async () => {
    const alice: FakeServerSocket = listener(ALICE);
    await deliver([EDIT]);

    // The incident is made private to a team Alice is not in.
    incidentRead.readers.delete(ALICE);
    await deliver([EDIT]);

    // Her answer is kept for those 30 seconds.
    expect(server.heardBy(alice)).toHaveLength(2);

    const now: number = Date.now();
    jest
      .spyOn(Date, "now")
      .mockReturnValue(now + RealtimeReaders.ENTRY_TTL_IN_MS + 1);
    await deliver([EDIT]);

    expect(server.heardBy(alice)).toHaveLength(2);
  });

  test("someone whose permissions change hears no more at once: their kept answer goes with their reader", async () => {
    const alice: FakeServerSocket = listener(ALICE);
    await deliver([EDIT]);

    // Taken out of the team that reads the incident, as every App server is told.
    incidentRead.readers.delete(ALICE);
    RealtimeAccessChanges.apply({
      kind: RealtimeAccessChangeKind.PermissionsChanged,
      userId: ALICE,
      projectId: TENANT_ID,
    });
    await deliver([EDIT]);

    expect(server.heardBy(alice)).toHaveLength(1);
  });

  test("a read that fails is not kept: the next delivery asks again", async () => {
    const alice: FakeServerSocket = listener(ALICE);
    jest
      .spyOn(incidentRead, "getReadableIds")
      .mockRejectedValueOnce(new Error("The database went away.") as never);

    await deliver([EDIT]);
    expect(server.heardBy(alice)).toEqual([]);

    await deliver([EDIT]);
    expect(server.heardBy(alice)).toHaveLength(1);
  });

  test("a page that joins after the room's first delivery hears the next one", async () => {
    listener(ALICE);
    await deliver([EDIT]);

    const later: FakeServerSocket = listener(ALICE);
    await deliver([CURSOR]);

    expect(server.heardBy(later)).toEqual([
      { kind: PostmortemDocumentEventKind.Awareness, update: "BAUG" },
    ]);
  });

  test("nothing to send, or nobody listening: nothing is sent and nobody's read asked", async () => {
    const read: SpyInstance<FakeIncidentRead["getReadableIds"]> = jest.spyOn(
      incidentRead,
      "getReadableIds",
    );

    listener(ALICE);
    await deliver([]);

    server.sockets = [];
    await deliver([EDIT]);

    expect(read).not.toHaveBeenCalled();
    expect(server.received.size).toBe(0);
  });

  test("before the postmortems written together have loaded, nothing is sent", async () => {
    const alice: FakeServerSocket = listener(ALICE);
    Realtime.setPostmortemDocuments(
      null as unknown as PostmortemDocumentRealtimeHandler,
    );

    await deliver([EDIT]);

    expect(server.heardBy(alice)).toEqual([]);
  });
});
