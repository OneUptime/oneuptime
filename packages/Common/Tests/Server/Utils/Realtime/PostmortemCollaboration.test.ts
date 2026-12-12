import PostmortemCollaboration, {
  getMentionContext,
  groupMentionsByAuthor,
  mergeOutgoingEvent,
} from "../../../../Server/Utils/Realtime/PostmortemCollaboration";
import Realtime from "../../../../Server/Utils/Realtime";
import RealtimeAudience from "../../../../Server/Utils/Realtime/RealtimeAudience";
import RealtimeReaders, {
  RealtimeReaderIdentity,
} from "../../../../Server/Utils/Realtime/RealtimeReaders";
import {
  RealtimeReadAccess,
  RealtimeReader,
} from "../../../../Server/Utils/Realtime/RealtimeReadAccess";
import {
  PostmortemDocumentAccess,
  PostmortemDocumentDelivery,
  PostmortemDocumentKnownState,
  PostmortemDocumentMembership,
  PostmortemDocumentOpening,
  PostmortemDocumentOutgoingEvent,
  PostmortemDocumentRefusedException,
  PostmortemDocumentSocket,
} from "../../../../Server/Utils/Realtime/PostmortemDocumentRealtime";
import {
  AwarenessEntry,
  AwarenessPerson,
  readAwarenessUpdate,
  writeAwarenessUpdate,
} from "../../../../Server/Utils/Realtime/PostmortemAwareness";
import PostmortemAwarenessOwnershipStore from "../../../../Server/Utils/Realtime/PostmortemAwarenessOwnership";
import type RedisType from "../../../../Server/Infrastructure/Redis";
import FakePostmortemAwarenessValkey, {
  FakeAwarenessValkeyEvalCall,
} from "../../TestingUtils/Redis/FakePostmortemAwarenessValkey";
import ModelPermission from "../../../../Server/Types/Database/Permissions/Index";
import IncidentPostmortemDocumentService, {
  ClosedPostmortemEditingSession,
  isKnownToDocument,
  POSTMORTEM_EDITING_SESSION_IDLE_MS,
  POSTMORTEM_WRITE_BACK_MAX_WAIT_MS,
  POSTMORTEM_WRITE_BACK_QUIET_MS,
} from "../../../../Server/Services/IncidentPostmortemDocumentService";
import IncidentPostmortemVersionService from "../../../../Server/Services/IncidentPostmortemVersionService";
import IncidentService from "../../../../Server/Services/IncidentService";
import ProjectService from "../../../../Server/Services/ProjectService";
import TeamMemberService from "../../../../Server/Services/TeamMemberService";
import UserNotificationSettingService from "../../../../Server/Services/UserNotificationSettingService";
import UserService from "../../../../Server/Services/UserService";
import PostmortemMentionNotifications, {
  PostmortemMentionPlace,
} from "../../../../Server/Utils/Incident/PostmortemMentionNotifications";
import logger from "../../../../Server/Utils/Logger";
import Incident from "../../../../Models/DatabaseModels/Incident";
import Project from "../../../../Models/DatabaseModels/Project";
import User from "../../../../Models/DatabaseModels/User";
import DatabaseCommonInteractionProps from "../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import Email from "../../../../Types/Email";
import NotAuthorizedException from "../../../../Types/Exception/NotAuthorizedException";
import Name from "../../../../Types/Name";
import ObjectID from "../../../../Types/ObjectID";
import PositiveNumber from "../../../../Types/PositiveNumber";
import {
  PostmortemDocumentEventKind,
  PostmortemDocumentRefusal,
} from "../../../../Types/Realtime/PostmortemDocumentMessages";
import UserType from "../../../../Types/UserType";
import {
  createDocument,
  createTextNode,
  DocumentNode,
  DocumentNodeType,
} from "../../../../Utils/CollaborativeDocument/DocumentJson";
import {
  applyDocumentToYFragment,
  bytesToBase64,
  createYDocFromMarkdown,
  getDocumentFragment,
} from "../../../../Utils/CollaborativeDocument/DocumentYjs";
import { pickColorForName } from "../../../../Utils/DistinctColor";
import RealtimeUtil from "../../../../Utils/Realtime";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock, SpyInstance } from "jest-mock";
import * as Y from "yjs";

/*
 * WRITING AN INCIDENT'S POSTMORTEM TOGETHER, LIVE (#12071): who may join and
 * edit, what each page holds, what leaves the server and when, and what an
 * editing session leaves behind.
 *
 *   - joining takes the incident's own read; editing, the update of its
 *     postmortem note the API would allow - a refusal, or a check that
 *     fails, is no;
 *   - a page's place in a room keeps the cursors it speaks for, and a page
 *     that goes takes them with it: the others hear it left;
 *   - what leaves for a room is held for a moment: one page's edits merged
 *     into one, a page's cursor as it last was;
 *   - the postmortem is written back 3 seconds after the last edit, 20 at
 *     most, and its editing session settled 2 minutes after;
 *   - a session that closes tells the people it newly mentions, each as
 *     the person whose edit mentioned them (#13703), with the words around
 *     them, and - when it changed the postmortem - says so in the feed and
 *     keeps a version.
 *
 * Every service is stood in for; Realtime's delivery is watched.
 */

const TENANT_ID: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const INCIDENT_ID: string = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
const OTHER_INCIDENT_ID: string = "bbbbbbbb-bbbb-4bbb-8bbb-000000000002";
const ALICE: string = "a1111111-1111-4111-8111-11111111111a";
const BOB: string = "b2222222-2222-4222-8222-22222222222b";
const CAROL: string = "c3333333-3333-4333-8333-33333333333c";

const ROOM_ID: string = RealtimeUtil.getPostmortemDocumentRoomId(
  TENANT_ID,
  INCIDENT_ID,
);

const NOW: number = Date.parse("2026-12-02T12:00:00.000Z");

const ALICE_PERSON: AwarenessPerson = {
  id: ALICE,
  name: "Alice Example",
  color: "#2563eb",
};

const IDENTITY: RealtimeReaderIdentity = {
  userId: ALICE,
  isMasterAdmin: false,
};

let deliveries: Array<PostmortemDocumentDelivery>;

const membershipOf: (
  overrides?: Partial<PostmortemDocumentMembership>,
) => PostmortemDocumentMembership = (
  overrides: Partial<PostmortemDocumentMembership> = {},
): PostmortemDocumentMembership => {
  return {
    tenantId: TENANT_ID,
    incidentId: INCIDENT_ID,
    roomId: ROOM_ID,
    canEdit: true,
    person: ALICE_PERSON,
    awarenessClients: new Map<number, number>(),
    ...overrides,
  };
};

// A document a page edits, and the edits it makes, one update each.
class PageDocument {
  public document: Y.Doc;
  public updates: Array<Uint8Array> = [];

  public constructor(clientId: number) {
    this.document = new Y.Doc();
    this.document.clientID = clientId;
    this.document.on("update", (update: Uint8Array): void => {
      this.updates.push(update);
    });
  }

  public type(text: string): Uint8Array {
    const content: Y.Text = this.document.getText("t");
    content.insert(content.length, text);
    return this.updates[this.updates.length - 1]!;
  }
}

const textOf: (updates: Array<Uint8Array>) => string = (
  updates: Array<Uint8Array>,
): string => {
  const document: Y.Doc = new Y.Doc();

  for (const update of updates) {
    Y.applyUpdate(document, update);
  }

  return document.getText("t").toString();
};

const awarenessOf: (
  clients: Array<{ clientId: number; clock: number; cursor?: number }>,
) => Uint8Array = (
  clients: Array<{ clientId: number; clock: number; cursor?: number }>,
): Uint8Array => {
  return writeAwarenessUpdate(
    clients.map(
      (client: {
        clientId: number;
        clock: number;
        cursor?: number;
      }): AwarenessEntry => {
        return {
          clientId: client.clientId,
          clock: client.clock,
          state: {
            user: { name: "Claims to be someone else" },
            cursor: client.cursor ?? 0,
          },
        };
      },
    ),
  );
};

const clientsOf: (event: PostmortemDocumentOutgoingEvent) => Array<number> = (
  event: PostmortemDocumentOutgoingEvent,
): Array<number> => {
  return (readAwarenessUpdate(event.update) || []).map(
    (entry: AwarenessEntry): number => {
      return entry.clientId;
    },
  );
};

// Lets promises started by a timer run to their end.
const settlePromises: () => Promise<void> = async (): Promise<void> => {
  for (let index: number = 0; index < 10; index++) {
    await Promise.resolve();
  }
};

beforeEach(() => {
  deliveries = [];
  PostmortemCollaboration.resetForTests();

  for (const level of ["debug", "info", "warn", "error"] as const) {
    jest.spyOn(logger, level).mockImplementation((() => {
      return undefined;
    }) as never);
  }

  jest
    .spyOn(Realtime, "deliverPostmortemDocumentEvents")
    .mockImplementation((async (delivery: PostmortemDocumentDelivery) => {
      deliveries.push(delivery);
    }) as never);
});

afterEach(() => {
  PostmortemCollaboration.resetForTests();
  jest.useRealTimers();
  jest.restoreAllMocks();
});

describe("Realtime asks this module", () => {
  test("which hands itself over as it loads", () => {
    expect(
      (Realtime as unknown as { postmortemDocuments: unknown })
        .postmortemDocuments,
    ).toBe(PostmortemCollaboration);
  });

  test("who may hear a postmortem: whoever reads its incident", () => {
    const access: RealtimeReadAccess = {
      readsEveryRecord: async (): Promise<boolean> => {
        return true;
      },
      getReadableIds: async (): Promise<Array<string>> => {
        return [];
      },
    };
    jest
      .spyOn(IncidentService, "getRealtimeReadAccess")
      .mockReturnValue(access);

    expect(PostmortemCollaboration.getIncidentReadAccess()).toBe(access);
  });
});

describe("merging what leaves for a room", () => {
  test("one page's edits, one after another, leave as one that is both", () => {
    const page: PageDocument = new PageDocument(1);
    const first: Uint8Array = page.type("Hello");
    const second: Uint8Array = page.type(" world");

    const events: Array<PostmortemDocumentOutgoingEvent> = mergeOutgoingEvent(
      [
        {
          kind: PostmortemDocumentEventKind.Update,
          update: first,
          exceptSocketId: "socket-1",
        },
      ],
      {
        kind: PostmortemDocumentEventKind.Update,
        update: second,
        exceptSocketId: "socket-1",
      },
    );

    expect(events).toHaveLength(1);
    expect(events[0]!.exceptSocketId).toBe("socket-1");
    expect(textOf([events[0]!.update])).toBe("Hello world");
    expect(textOf([events[0]!.update])).toBe(textOf([first, second]));

    // The merged update brings a page to exactly where both would.
    const merged: Y.Doc = new Y.Doc();
    Y.applyUpdate(merged, events[0]!.update);
    expect(Array.from(Y.encodeStateVector(merged))).toEqual(
      Array.from(Y.encodeStateVector(page.document)),
    );
  });

  test("many edits of one page leave as one", () => {
    const page: PageDocument = new PageDocument(1);
    let events: Array<PostmortemDocumentOutgoingEvent> = [];

    for (const word of ["The ", "disk ", "filled ", "up."]) {
      events = mergeOutgoingEvent(events, {
        kind: PostmortemDocumentEventKind.Update,
        update: page.type(word),
        exceptSocketId: "socket-1",
      });
    }

    expect(events).toHaveLength(1);
    expect(textOf([events[0]!.update])).toBe("The disk filled up.");
  });

  test("edits of two pages stay apart, each kept from the page that made it", () => {
    const alice: PageDocument = new PageDocument(1);
    const bob: PageDocument = new PageDocument(2);

    const events: Array<PostmortemDocumentOutgoingEvent> = mergeOutgoingEvent(
      [
        {
          kind: PostmortemDocumentEventKind.Update,
          update: alice.type("Alice"),
          exceptSocketId: "socket-alice",
        },
      ],
      {
        kind: PostmortemDocumentEventKind.Update,
        update: bob.type("Bob"),
        exceptSocketId: "socket-bob",
      },
    );

    expect(
      events.map((event: PostmortemDocumentOutgoingEvent): string | null => {
        return event.exceptSocketId;
      }),
    ).toEqual(["socket-alice", "socket-bob"]);
    expect(textOf([events[0]!.update])).toBe("Alice");
    expect(textOf([events[1]!.update])).toBe("Bob");
  });

  test("the server's own edits merge with each other, never with a page's", () => {
    const page: PageDocument = new PageDocument(1);
    const server: PageDocument = new PageDocument(9);

    let events: Array<PostmortemDocumentOutgoingEvent> = [];
    events = mergeOutgoingEvent(events, {
      kind: PostmortemDocumentEventKind.Update,
      update: page.type("Typed. "),
      exceptSocketId: "socket-1",
    });
    events = mergeOutgoingEvent(events, {
      kind: PostmortemDocumentEventKind.Update,
      update: server.type("Merged "),
      exceptSocketId: null,
    });
    events = mergeOutgoingEvent(events, {
      kind: PostmortemDocumentEventKind.Update,
      update: server.type("note."),
      exceptSocketId: null,
    });

    expect(events).toHaveLength(2);
    expect(events[1]!.exceptSocketId).toBeNull();
    expect(textOf([events[1]!.update])).toBe("Merged note.");
  });

  test("an edit after a cursor is not merged across it: the order stays", () => {
    const page: PageDocument = new PageDocument(1);

    let events: Array<PostmortemDocumentOutgoingEvent> = [];
    events = mergeOutgoingEvent(events, {
      kind: PostmortemDocumentEventKind.Update,
      update: page.type("One. "),
      exceptSocketId: "socket-1",
    });
    events = mergeOutgoingEvent(events, {
      kind: PostmortemDocumentEventKind.Awareness,
      update: awarenessOf([{ clientId: 1, clock: 1 }]),
      exceptSocketId: "socket-1",
    });
    events = mergeOutgoingEvent(events, {
      kind: PostmortemDocumentEventKind.Update,
      update: page.type("Two."),
      exceptSocketId: "socket-1",
    });

    expect(
      events.map((event: PostmortemDocumentOutgoingEvent): string => {
        return event.kind;
      }),
    ).toEqual([
      PostmortemDocumentEventKind.Update,
      PostmortemDocumentEventKind.Awareness,
      PostmortemDocumentEventKind.Update,
    ]);
  });

  test("a page's cursor replaces the cursor it sent before for the same clients", () => {
    const stale: PostmortemDocumentOutgoingEvent = {
      kind: PostmortemDocumentEventKind.Awareness,
      update: awarenessOf([{ clientId: 1, clock: 1, cursor: 3 }]),
      exceptSocketId: "socket-1",
    };
    const fresh: PostmortemDocumentOutgoingEvent = {
      kind: PostmortemDocumentEventKind.Awareness,
      update: awarenessOf([{ clientId: 1, clock: 2, cursor: 9 }]),
      exceptSocketId: "socket-1",
    };

    expect(mergeOutgoingEvent([stale], fresh)).toEqual([fresh]);
  });

  test("a cursor for more clients replaces one for fewer; one for fewer replaces nothing", () => {
    const one: PostmortemDocumentOutgoingEvent = {
      kind: PostmortemDocumentEventKind.Awareness,
      update: awarenessOf([{ clientId: 1, clock: 1 }]),
      exceptSocketId: "socket-1",
    };
    const both: PostmortemDocumentOutgoingEvent = {
      kind: PostmortemDocumentEventKind.Awareness,
      update: awarenessOf([
        { clientId: 1, clock: 2 },
        { clientId: 2, clock: 1 },
      ]),
      exceptSocketId: "socket-1",
    };

    expect(mergeOutgoingEvent([one], both)).toEqual([both]);
    // Client 2 would be lost if `both` went: it stays.
    expect(
      mergeOutgoingEvent([both], one).map(
        (event: PostmortemDocumentOutgoingEvent): Array<number> => {
          return clientsOf(event);
        },
      ),
    ).toEqual([[1, 2], [1]]);
  });

  test("another page's cursor for the same client stays", () => {
    const mine: PostmortemDocumentOutgoingEvent = {
      kind: PostmortemDocumentEventKind.Awareness,
      update: awarenessOf([{ clientId: 1, clock: 1 }]),
      exceptSocketId: "socket-1",
    };
    const theirs: PostmortemDocumentOutgoingEvent = {
      kind: PostmortemDocumentEventKind.Awareness,
      update: awarenessOf([{ clientId: 1, clock: 2 }]),
      exceptSocketId: "socket-2",
    };

    expect(mergeOutgoingEvent([mine], theirs)).toEqual([mine, theirs]);
  });

  test("a cursor replaces only cursors: the edits held before it stay, in order", () => {
    const page: PageDocument = new PageDocument(1);
    const edit: PostmortemDocumentOutgoingEvent = {
      kind: PostmortemDocumentEventKind.Update,
      update: page.type("Kept."),
      exceptSocketId: "socket-1",
    };
    const stale: PostmortemDocumentOutgoingEvent = {
      kind: PostmortemDocumentEventKind.Awareness,
      update: awarenessOf([{ clientId: 1, clock: 1 }]),
      exceptSocketId: "socket-1",
    };
    const fresh: PostmortemDocumentOutgoingEvent = {
      kind: PostmortemDocumentEventKind.Awareness,
      update: awarenessOf([{ clientId: 1, clock: 2 }]),
      exceptSocketId: "socket-1",
    };

    expect(mergeOutgoingEvent([edit, stale], fresh)).toEqual([edit, fresh]);
  });

  test("the events held are not changed: a new list is handed back", () => {
    const page: PageDocument = new PageDocument(1);
    const held: Array<PostmortemDocumentOutgoingEvent> = [
      {
        kind: PostmortemDocumentEventKind.Update,
        update: page.type("Held."),
        exceptSocketId: "socket-1",
      },
    ];
    const heldUpdate: Uint8Array = held[0]!.update;

    mergeOutgoingEvent(held, {
      kind: PostmortemDocumentEventKind.Update,
      update: page.type(" More."),
      exceptSocketId: "socket-1",
    });

    expect(held).toHaveLength(1);
    expect(held[0]!.update).toBe(heldUpdate);
  });
});

describe("who may join and edit", () => {
  // The people who may read the incident, and who may update its note.
  let readers: Set<string>;
  let editors: Set<string>;
  let audienceQuestions: Array<{
    tenantId: string;
    access: RealtimeReadAccess;
    readers: Array<RealtimeReaderIdentity>;
    modelIds: Array<string>;
    deadlineMs?: number | undefined;
  }>;
  let remembered: Map<string, unknown>;
  let updateQuestions: Array<{
    query: Record<string, unknown>;
    data: Record<string, unknown>;
    props: DatabaseCommonInteractionProps;
  }>;
  let counted: Array<{
    query: unknown;
    props: DatabaseCommonInteractionProps;
  }>;
  const INCIDENT_READ: RealtimeReadAccess = {
    readsEveryRecord: async (): Promise<boolean> => {
      return false;
    },
    getReadableIds: async (): Promise<Array<string>> => {
      return [];
    },
  };

  const propsOf: (userId: string) => DatabaseCommonInteractionProps = (
    userId: string,
  ): DatabaseCommonInteractionProps => {
    return {
      userId: new ObjectID(userId),
      userType: UserType.User,
      tenantId: new ObjectID(TENANT_ID),
    };
  };

  beforeEach(() => {
    jest.useFakeTimers({ now: NOW, doNotFake: ["nextTick", "setImmediate"] });
    readers = new Set<string>([ALICE, BOB]);
    editors = new Set<string>([ALICE]);
    audienceQuestions = [];
    remembered = new Map<string, unknown>();
    updateQuestions = [];
    counted = [];

    jest
      .spyOn(IncidentService, "getRealtimeReadAccess")
      .mockReturnValue(INCIDENT_READ);

    jest
      .spyOn(RealtimeAudience, "getReadableIds")
      .mockImplementation((async (data: {
        tenantId: string;
        access: RealtimeReadAccess;
        readers: Array<RealtimeReaderIdentity>;
        modelIds: Array<string>;
        deadlineMs?: number | undefined;
      }) => {
        audienceQuestions.push(data);
        const readable: Map<string, Set<string>> = new Map<
          string,
          Set<string>
        >();

        for (const reader of data.readers) {
          if (readers.has(reader.userId)) {
            readable.set(
              RealtimeReaders.getKey(reader, data.tenantId),
              new Set<string>(
                data.modelIds.map((modelId: string): string => {
                  return modelId.toLowerCase();
                }),
              ),
            );
          }
        }

        return readable;
      }) as never);

    jest.spyOn(RealtimeReaders, "getReader").mockImplementation((async (
      identity: RealtimeReaderIdentity,
      projectId: string,
    ) => {
      const reader: RealtimeReader = {
        key: RealtimeReaders.getKey(identity, projectId),
        props: propsOf(identity.userId),
        remember: async <T>(
          key: string,
          work: () => Promise<T>,
        ): Promise<T> => {
          const cacheKey: string = `${identity.userId}:${key}`;

          if (!remembered.has(cacheKey)) {
            remembered.set(cacheKey, await work());
          }

          return remembered.get(cacheKey) as T;
        },
      };

      return reader;
    }) as never);

    jest
      .spyOn(ModelPermission, "checkUpdateQueryPermissions")
      .mockImplementation((async (
        _modelType: unknown,
        query: Record<string, unknown>,
        data: Record<string, unknown>,
        props: DatabaseCommonInteractionProps,
      ) => {
        updateQuestions.push({ query: query, data: data, props: props });

        if (!editors.has(props.userId!.toString())) {
          throw new NotAuthorizedException(
            "You do not have permission to edit this incident.",
          );
        }

        return { ...query, isPrivate: "as the update would narrow it" };
      }) as never);

    jest.spyOn(IncidentService, "countBy").mockImplementation((async (data: {
      query: unknown;
      props: DatabaseCommonInteractionProps;
    }) => {
      counted.push(data);
      return new PositiveNumber(1);
    }) as never);
  });

  const decide: (
    identity?: RealtimeReaderIdentity,
    incidentId?: string,
  ) => Promise<PostmortemDocumentAccess> = async (
    identity: RealtimeReaderIdentity = IDENTITY,
    incidentId: string = INCIDENT_ID,
  ): Promise<PostmortemDocumentAccess> => {
    return await PostmortemCollaboration.decideAccess({
      identity: identity,
      tenantId: TENANT_ID,
      incidentId: incidentId,
    });
  };

  test("someone who reads the incident and may update its note joins to edit", async () => {
    await expect(decide()).resolves.toEqual({ canRead: true, canEdit: true });

    // Asked as a live update of the incident is: by the incident's own read.
    expect(audienceQuestions).toHaveLength(1);
    expect(audienceQuestions[0]!.tenantId).toBe(TENANT_ID);
    expect(audienceQuestions[0]!.access).toBe(INCIDENT_READ);
    expect(audienceQuestions[0]!.readers).toEqual([IDENTITY]);
    expect(audienceQuestions[0]!.modelIds).toEqual([INCIDENT_ID]);
    expect(audienceQuestions[0]!.deadlineMs).toBe(
      NOW + PostmortemCollaboration.ACCESS_DECISION_TIMEOUT_MS,
    );

    // Edited as the API would update its postmortem note.
    expect(updateQuestions).toEqual([
      {
        query: { _id: INCIDENT_ID, projectId: new ObjectID(TENANT_ID) },
        data: { postmortemNote: "" },
        props: propsOf(ALICE),
      },
    ]);
    expect(counted).toEqual([
      {
        query: {
          _id: INCIDENT_ID,
          projectId: new ObjectID(TENANT_ID),
          isPrivate: "as the update would narrow it",
        },
        props: { isRoot: true },
      },
    ]);
  });

  test("someone who reads it but may not update its note joins read-only", async () => {
    await expect(
      decide({ userId: BOB, isMasterAdmin: false }),
    ).resolves.toEqual({ canRead: true, canEdit: false });
  });

  test("an update that would reach no incident - a private one of another team's - is read-only", async () => {
    jest
      .spyOn(IncidentService, "countBy")
      .mockResolvedValue(new PositiveNumber(0) as never);

    await expect(decide()).resolves.toEqual({ canRead: true, canEdit: false });
  });

  test("someone who may not read the incident joins nothing, and is not asked about editing", async () => {
    readers = new Set<string>([BOB]);

    await expect(decide()).resolves.toEqual({
      canRead: false,
      canEdit: false,
    });
    expect(updateQuestions).toEqual([]);
  });

  test("an incident id in another case is the same incident", async () => {
    await expect(decide(IDENTITY, INCIDENT_ID.toUpperCase())).resolves.toEqual({
      canRead: true,
      canEdit: true,
    });
  });

  test("whether they may edit is remembered with their reader: asked once, per incident", async () => {
    await PostmortemCollaboration.canEditPostmortem({
      identity: IDENTITY,
      tenantId: TENANT_ID,
      incidentId: INCIDENT_ID,
    });
    await PostmortemCollaboration.canEditPostmortem({
      identity: IDENTITY,
      tenantId: TENANT_ID,
      incidentId: INCIDENT_ID.toUpperCase(),
    });
    await PostmortemCollaboration.canEditPostmortem({
      identity: IDENTITY,
      tenantId: TENANT_ID,
      incidentId: OTHER_INCIDENT_ID,
    });

    expect(updateQuestions).toHaveLength(2);
    expect(Array.from(remembered.keys())).toEqual([
      `${ALICE}:postmortem-document-edit:${INCIDENT_ID}`,
      `${ALICE}:postmortem-document-edit:${OTHER_INCIDENT_ID}`,
    ]);
  });

  test("a person whose permissions cannot be read now may not edit", async () => {
    jest
      .spyOn(RealtimeReaders, "getReader")
      .mockRejectedValue(new Error("The permission cache is down.") as never);

    await expect(
      PostmortemCollaboration.canEditPostmortem({
        identity: IDENTITY,
        tenantId: TENANT_ID,
        incidentId: INCIDENT_ID,
      }),
    ).resolves.toBe(false);
    expect(logger.error).toHaveBeenCalled();
  });

  test("a person who reads nothing in the project - not a member any more - may not edit", async () => {
    jest.spyOn(RealtimeReaders, "getReader").mockResolvedValue(null as never);

    await expect(
      PostmortemCollaboration.canEditPostmortem({
        identity: IDENTITY,
        tenantId: TENANT_ID,
        incidentId: INCIDENT_ID,
      }),
    ).resolves.toBe(false);
  });

  test("a count that fails is a no", async () => {
    jest
      .spyOn(IncidentService, "countBy")
      .mockRejectedValue(new Error("The database went away.") as never);

    await expect(decide()).resolves.toEqual({ canRead: true, canEdit: false });
  });
});

describe("the person a page is", () => {
  test("named as their account says, their colour their own, their id in lower case", async () => {
    jest.spyOn(UserService, "findOneById").mockImplementation((async () => {
      const user: User = new User();
      user.name = new Name("Alice Example");
      user.email = new Email("alice@example.com");
      return user;
    }) as never);

    await expect(
      PostmortemCollaboration.describePerson(ALICE.toUpperCase()),
    ).resolves.toEqual({
      id: ALICE,
      name: "Alice Example",
      color: pickColorForName(ALICE).toString(),
    });
  });

  test("by their email when they have no name, and by nothing when they cannot be read", async () => {
    jest.spyOn(UserService, "findOneById").mockImplementation((async () => {
      const user: User = new User();
      user.email = new Email("alice@example.com");
      return user;
    }) as never);

    expect((await PostmortemCollaboration.describePerson(ALICE)).name).toBe(
      "alice@example.com",
    );

    jest
      .spyOn(UserService, "findOneById")
      .mockRejectedValue(new Error("The database went away.") as never);

    await expect(
      PostmortemCollaboration.describePerson(ALICE),
    ).resolves.toEqual({
      id: ALICE,
      name: "",
      color: pickColorForName(ALICE).toString(),
    });
  });

  test("each person keeps one colour, and two people mostly differ", () => {
    const colors: Set<string> = new Set<string>(
      [ALICE, BOB, CAROL].map((userId: string): string => {
        return pickColorForName(userId).toString();
      }),
    );

    expect(pickColorForName(ALICE).toString()).toBe(
      pickColorForName(ALICE).toString(),
    );
    expect(colors.size).toBeGreaterThan(1);
  });
});

describe("the pages in a room", () => {
  const SOCKET: PostmortemDocumentSocket = { id: "socket-1" };

  beforeEach(() => {
    jest.useFakeTimers({ now: NOW, doNotFake: ["nextTick", "setImmediate"] });
  });

  test("a page's place is kept by its socket and room", () => {
    const membership: PostmortemDocumentMembership = membershipOf();

    PostmortemCollaboration.addMembership(SOCKET, membership);

    expect(PostmortemCollaboration.getMembership(SOCKET, ROOM_ID)).toBe(
      membership,
    );
    expect(PostmortemCollaboration.getMemberships(SOCKET)).toEqual([
      membership,
    ]);
    expect(
      PostmortemCollaboration.getMembership({ id: "socket-1" }, ROOM_ID),
    ).toBeNull();
    expect(PostmortemCollaboration.getMembership(SOCKET, "another-room")).toBe(
      null,
    );
  });

  test("a page joining again - a reconnect - keeps the cursors it spoke for", () => {
    PostmortemCollaboration.addMembership(
      SOCKET,
      membershipOf({ awarenessClients: new Map<number, number>([[7, 3]]) }),
    );

    const again: PostmortemDocumentMembership = membershipOf({
      canEdit: false,
    });
    PostmortemCollaboration.addMembership(SOCKET, again);

    expect(PostmortemCollaboration.getMembership(SOCKET, ROOM_ID)).toBe(again);
    expect(Array.from(again.awarenessClients.entries())).toEqual([[7, 3]]);
  });

  test("a page that goes takes its cursors: the others hear its clients left", async () => {
    PostmortemCollaboration.addMembership(
      SOCKET,
      membershipOf({
        awarenessClients: new Map<number, number>([
          [7, 3],
          [8, 0],
        ]),
      }),
    );

    const removed: PostmortemDocumentMembership | null =
      PostmortemCollaboration.removeMembership(SOCKET, ROOM_ID);

    expect(removed?.roomId).toBe(ROOM_ID);
    expect(PostmortemCollaboration.getMembership(SOCKET, ROOM_ID)).toBeNull();
    expect(PostmortemCollaboration.getMemberships(SOCKET)).toEqual([]);

    await PostmortemCollaboration.flushAll();

    expect(deliveries).toHaveLength(1);
    expect(deliveries[0]!.roomId).toBe(ROOM_ID);
    expect(deliveries[0]!.events).toHaveLength(1);

    const left: PostmortemDocumentOutgoingEvent = deliveries[0]!.events[0]!;
    expect(left.kind).toBe(PostmortemDocumentEventKind.Awareness);
    // Not back to the page that went.
    expect(left.exceptSocketId).toBe("socket-1");
    expect(readAwarenessUpdate(left.update)).toEqual([
      { clientId: 7, clock: 4, state: null },
      { clientId: 8, clock: 1, state: null },
    ]);
  });

  test("a page that never showed a cursor goes without a word", async () => {
    PostmortemCollaboration.addMembership(SOCKET, membershipOf());
    PostmortemCollaboration.removeMembership(SOCKET, ROOM_ID);

    await PostmortemCollaboration.flushAll();

    expect(deliveries).toEqual([]);
  });

  test("a page that was not in the room has nothing to take away", () => {
    expect(
      PostmortemCollaboration.removeMembership(SOCKET, ROOM_ID),
    ).toBeNull();
    PostmortemCollaboration.addMembership(SOCKET, membershipOf());
    expect(
      PostmortemCollaboration.removeMembership(SOCKET, "another-room"),
    ).toBeNull();
  });

  test("a page in two postmortems is in both, and leaves each on its own", () => {
    const otherRoom: string = RealtimeUtil.getPostmortemDocumentRoomId(
      TENANT_ID,
      OTHER_INCIDENT_ID,
    );

    PostmortemCollaboration.addMembership(SOCKET, membershipOf());
    PostmortemCollaboration.addMembership(
      SOCKET,
      membershipOf({ incidentId: OTHER_INCIDENT_ID, roomId: otherRoom }),
    );

    expect(PostmortemCollaboration.getMemberships(SOCKET)).toHaveLength(2);

    PostmortemCollaboration.removeMembership(SOCKET, ROOM_ID);

    expect(
      PostmortemCollaboration.getMemberships(SOCKET).map(
        (membership: PostmortemDocumentMembership): string => {
          return membership.roomId;
        },
      ),
    ).toEqual([otherRoom]);
  });
});

describe("a page's cursor", () => {
  const SOCKET_ID: string = "socket-1";

  beforeEach(() => {
    jest.useFakeTimers({ now: NOW, doNotFake: ["nextTick", "setImmediate"] });
  });

  test("goes to the others as the person the page is, and its clients are remembered", async () => {
    const membership: PostmortemDocumentMembership = membershipOf();

    expect(
      await PostmortemCollaboration.applyAwareness({
        socketId: SOCKET_ID,
        membership: membership,
        update: awarenessOf([
          { clientId: 7, clock: 2, cursor: 5 },
          { clientId: 8, clock: 4, cursor: 1 },
        ]),
      }),
    ).toBe(true);

    expect(Array.from(membership.awarenessClients.entries())).toEqual([
      [7, 2],
      [8, 4],
    ]);

    await PostmortemCollaboration.flushAll();

    const event: PostmortemDocumentOutgoingEvent = deliveries[0]!.events[0]!;
    expect(event.kind).toBe(PostmortemDocumentEventKind.Awareness);
    expect(event.exceptSocketId).toBe(SOCKET_ID);
    expect(readAwarenessUpdate(event.update)).toEqual([
      {
        clientId: 7,
        clock: 2,
        state: { user: ALICE_PERSON, cursor: 5 },
      },
      {
        clientId: 8,
        clock: 4,
        state: { user: ALICE_PERSON, cursor: 1 },
      },
    ]);
  });

  test("a client that left is forgotten, and its leaving goes to the others", async () => {
    const membership: PostmortemDocumentMembership = membershipOf({
      awarenessClients: new Map<number, number>([
        [7, 2],
        [8, 4],
      ]),
    });

    await PostmortemCollaboration.applyAwareness({
      socketId: SOCKET_ID,
      membership: membership,
      update: writeAwarenessUpdate([{ clientId: 7, clock: 3, state: null }]),
    });

    expect(Array.from(membership.awarenessClients.entries())).toEqual([[8, 4]]);

    await PostmortemCollaboration.flushAll();

    expect(readAwarenessUpdate(deliveries[0]!.events[0]!.update)).toEqual([
      { clientId: 7, clock: 3, state: null },
    ]);
  });

  test("something that is no awareness update goes nowhere", async () => {
    const membership: PostmortemDocumentMembership = membershipOf();

    expect(
      await PostmortemCollaboration.applyAwareness({
        socketId: SOCKET_ID,
        membership: membership,
        update: new Uint8Array([1, 2, 3, 4, 5]),
      }),
    ).toBe(false);

    await PostmortemCollaboration.flushAll();

    expect(membership.awarenessClients.size).toBe(0);
    expect(deliveries).toEqual([]);
  });

  /*
   * The first page to speak for a client keeps it: another page naming the
   * same client could otherwise move that cursor, or say it left as its
   * own page closes.
   */
  test("another page cannot speak for a client one page speaks for, until that page leaves", async () => {
    const first: PostmortemDocumentMembership = membershipOf();
    const second: PostmortemDocumentMembership = membershipOf();

    await PostmortemCollaboration.applyAwareness({
      socketId: SOCKET_ID,
      membership: first,
      update: awarenessOf([{ clientId: 7, clock: 2, cursor: 5 }]),
    });

    expect(
      await PostmortemCollaboration.applyAwareness({
        socketId: "socket-2",
        membership: second,
        update: writeAwarenessUpdate([{ clientId: 7, clock: 9, state: null }]),
      }),
    ).toBe(true);

    await PostmortemCollaboration.flushAll();

    // Only the first page's cursor went out; the second page's claim to it did not.
    expect(
      deliveries.flatMap(
        (delivery: { events: Array<PostmortemDocumentOutgoingEvent> }) => {
          return delivery.events.map(
            (event: PostmortemDocumentOutgoingEvent) => {
              return event.exceptSocketId;
            },
          );
        },
      ),
    ).toEqual([SOCKET_ID]);
    expect(second.awarenessClients.size).toBe(0);
    expect(Array.from(first.awarenessClients.keys())).toEqual([7]);

    // Once the first page leaves the room, the client is free.
    const socket: { id: string } = { id: SOCKET_ID };
    PostmortemCollaboration.addMembership(socket as never, first);
    PostmortemCollaboration.removeMembership(socket as never, first.roomId);

    await PostmortemCollaboration.applyAwareness({
      socketId: "socket-2",
      membership: second,
      update: awarenessOf([{ clientId: 7, clock: 10, cursor: 1 }]),
    });

    expect(Array.from(second.awarenessClients.keys())).toEqual([7]);
  });

  test("moving it again before the others heard: they hear only where it is now", async () => {
    const membership: PostmortemDocumentMembership = membershipOf();

    for (let clock: number = 1; clock <= 5; clock++) {
      await PostmortemCollaboration.applyAwareness({
        socketId: SOCKET_ID,
        membership: membership,
        update: awarenessOf([{ clientId: 7, clock: clock, cursor: clock }]),
      });
    }

    await PostmortemCollaboration.flushAll();

    expect(deliveries[0]!.events).toHaveLength(1);
    expect(
      readAwarenessUpdate(deliveries[0]!.events[0]!.update)![0]!.clock,
    ).toBe(5);
  });
});

describe("cursor ownership across App servers (#12109)", () => {
  const BOB_PERSON: AwarenessPerson = {
    id: BOB,
    name: "Bob Example",
    color: "#16a34a",
  };

  interface IsolatedAppServer {
    collaboration: typeof PostmortemCollaboration;
    delivered: Array<PostmortemDocumentDelivery>;
  }

  let valkey: FakePostmortemAwarenessValkey;
  let isolatedServers: Array<IsolatedAppServer>;

  const startIsolatedServer: () => IsolatedAppServer =
    (): IsolatedAppServer => {
      const delivered: Array<PostmortemDocumentDelivery> = [];
      let loadedCollaboration: typeof PostmortemCollaboration | null = null;

      jest.isolateModules((): void => {
        /*
         * Stub out unrelated database services inside the isolated module
         * registry so loading two independent PostmortemCollaboration server
         * instances exercises real PostmortemCollaboration,
         * PostmortemAwarenessOwnershipStore and Redis without re-evaluating
         * hundreds of models.
         */
        jest.doMock("yjs", () => {
          return Y;
        });
        jest.doMock("../../../../Server/Utils/Realtime", () => {
          return {
            __esModule: true,
            default: {
              setPostmortemDocuments: jest.fn(),
              deliverPostmortemDocumentEvents: async (
                delivery: PostmortemDocumentDelivery,
              ): Promise<void> => {
                delivered.push(delivery);
              },
            },
          };
        });
        jest.doMock(
          "../../../../Server/Utils/Realtime/RealtimeAudience",
          () => {
            return { __esModule: true, default: {} };
          },
        );
        jest.doMock("../../../../Server/Utils/Realtime/RealtimeReaders", () => {
          return { __esModule: true, default: {} };
        });
        jest.doMock(
          "../../../../Server/Types/Database/Permissions/Index",
          () => {
            return { __esModule: true, default: {} };
          },
        );
        jest.doMock("../../../../Server/Services/IncidentService", () => {
          return { __esModule: true, default: {} };
        });
        jest.doMock(
          "../../../../Server/Services/IncidentPostmortemDocumentService",
          () => {
            return {
              __esModule: true,
              default: {},
              POSTMORTEM_EDITING_SESSION_IDLE_MS: 120_000,
              POSTMORTEM_WRITE_BACK_MAX_WAIT_MS: 20_000,
              POSTMORTEM_WRITE_BACK_QUIET_MS: 3_000,
            };
          },
        );
        jest.doMock("../../../../Server/Services/UserService", () => {
          return { __esModule: true, default: {} };
        });
        jest.doMock(
          "../../../../Server/Services/IncidentPostmortemVersionService",
          () => {
            return { __esModule: true, default: {} };
          },
        );
        jest.doMock(
          "../../../../Server/Utils/Incident/PostmortemMentionNotifications",
          () => {
            return {
              __esModule: true,
              default: {},
              PostmortemMentionPlace: {},
            };
          },
        );

        /* eslint-disable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */
        const redis: typeof RedisType =
          require("../../../../Server/Infrastructure/Redis").default;
        const collaboration: typeof PostmortemCollaboration =
          require("../../../../Server/Utils/Realtime/PostmortemCollaboration").default;
        /* eslint-enable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */

        jest.spyOn(redis, "isConnected").mockReturnValue(true);
        jest
          .spyOn(redis, "getClient")
          .mockReturnValue(
            valkey as unknown as ReturnType<typeof redis.getClient>,
          );

        loadedCollaboration = collaboration;
      });

      const server: IsolatedAppServer = {
        collaboration: loadedCollaboration!,
        delivered: delivered,
      };
      isolatedServers.push(server);
      return server;
    };

  beforeEach(() => {
    jest.useFakeTimers({ now: NOW, doNotFake: ["nextTick", "setImmediate"] });
    valkey = new FakePostmortemAwarenessValkey();
    isolatedServers = [];
  });

  afterEach(() => {
    for (const server of isolatedServers) {
      server.collaboration.resetForTests();
    }

    isolatedServers = [];
  });

  test("two App servers sharing Valkey refuse cross-server cursor hijacking, accept partial batches and release on leave", async () => {
    const serverA: IsolatedAppServer = startIsolatedServer();
    const serverB: IsolatedAppServer = startIsolatedServer();

    const aliceSocket: PostmortemDocumentSocket = { id: "socket-a" };
    const aliceMembership: PostmortemDocumentMembership = membershipOf();
    const bobMembership: PostmortemDocumentMembership = membershipOf({
      person: BOB_PERSON,
    });

    serverA.collaboration.addMembership(aliceSocket, aliceMembership);

    await serverA.collaboration.applyAwareness({
      socketId: aliceSocket.id,
      membership: aliceMembership,
      update: awarenessOf([{ clientId: 7, clock: 1, cursor: 3 }]),
    });

    // Bob on Server B tries to announce Alice's cursor left -> refused.
    await serverB.collaboration.applyAwareness({
      socketId: "socket-b",
      membership: bobMembership,
      update: writeAwarenessUpdate([{ clientId: 7, clock: 9, state: null }]),
    });

    // Bob sends a batch with Alice's client 7 and his own client 8 -> only 8 goes out.
    await serverB.collaboration.applyAwareness({
      socketId: "socket-b",
      membership: bobMembership,
      update: awarenessOf([
        { clientId: 7, clock: 10, cursor: 99 },
        { clientId: 8, clock: 1, cursor: 2 },
      ]),
    });

    await serverA.collaboration.flushAll();
    await serverB.collaboration.flushAll();

    expect(serverB.delivered).toHaveLength(1);
    expect(
      readAwarenessUpdate(serverB.delivered[0]!.events[0]!.update),
    ).toEqual([
      {
        clientId: 8,
        clock: 1,
        state: { user: BOB_PERSON, cursor: 2 },
      },
    ]);
    expect(Array.from(bobMembership.awarenessClients.keys())).toEqual([8]);

    // Once Alice leaves on Server A, Bob on Server B can claim client 7.
    serverA.collaboration.removeMembership(aliceSocket, ROOM_ID);
    await serverA.collaboration.flushAll();

    await serverB.collaboration.applyAwareness({
      socketId: "socket-b",
      membership: bobMembership,
      update: awarenessOf([{ clientId: 7, clock: 11, cursor: 4 }]),
    });

    expect(Array.from(bobMembership.awarenessClients.keys())).toEqual([8, 7]);
  });

  test("leaving a room while an awareness claim is in flight releases the claim and never broadcasts a ghost cursor", async () => {
    const store: PostmortemAwarenessOwnershipStore =
      new PostmortemAwarenessOwnershipStore({
        getClient: () => {
          return valkey;
        },
        refreshIntervalMs: 0,
      });
    PostmortemCollaboration.setAwarenessOwnershipStoreForTests(store);

    const socket: PostmortemDocumentSocket = { id: "socket-leaving" };
    const membership: PostmortemDocumentMembership = membershipOf();
    PostmortemCollaboration.addMembership(socket, membership);

    let resumeFirstEval: (() => void) | null = null;
    let pausedOnce: boolean = false;
    valkey.beforeEval = async (): Promise<void> => {
      if (!pausedOnce) {
        pausedOnce = true;
        await new Promise<void>((resolve: () => void): void => {
          resumeFirstEval = resolve;
        });
      }
    };

    const inFlight: Promise<boolean> = PostmortemCollaboration.applyAwareness({
      socketId: socket.id,
      membership: membership,
      update: awarenessOf([{ clientId: 7, clock: 1, cursor: 5 }]),
    });
    await settlePromises();

    // Socket disconnects before the Valkey claim resolves.
    PostmortemCollaboration.removeMembership(socket, ROOM_ID);
    resumeFirstEval!();

    await expect(inFlight).resolves.toBe(true);
    await PostmortemCollaboration.flushAll();

    // Ghost cursor was never queued, and Valkey no longer holds a claim for client 7.
    expect(deliveries).toEqual([]);
    expect(valkey.getLiveEntry(store.getClaimKey(ROOM_ID, 7))).toBeNull();
    expect(store.getLocalSpeaker(ROOM_ID, 7)).toBeUndefined();
  });

  test("back-to-back updates from the same socket run in order so a slow earlier update never overwrites a leave", async () => {
    const store: PostmortemAwarenessOwnershipStore =
      new PostmortemAwarenessOwnershipStore({
        getClient: () => {
          return valkey;
        },
        refreshIntervalMs: 0,
      });
    PostmortemCollaboration.setAwarenessOwnershipStoreForTests(store);

    const membership: PostmortemDocumentMembership = membershipOf();

    let resumeFirst: (() => void) | null = null;
    let callCount: number = 0;
    valkey.beforeEval = async (): Promise<void> => {
      callCount++;
      if (callCount === 1) {
        await new Promise<void>((resolve: () => void): void => {
          resumeFirst = resolve;
        });
      }
    };

    const first: Promise<boolean> = PostmortemCollaboration.applyAwareness({
      socketId: "socket-1",
      membership: membership,
      update: awarenessOf([{ clientId: 7, clock: 1, cursor: 5 }]),
    });
    const second: Promise<boolean> = PostmortemCollaboration.applyAwareness({
      socketId: "socket-1",
      membership: membership,
      update: writeAwarenessUpdate([{ clientId: 7, clock: 2, state: null }]),
    });

    await settlePromises();
    resumeFirst!();

    await Promise.all([first, second]);
    await PostmortemCollaboration.flushAll();

    // Final state reflects the second update (left), never resurrected by the first.
    expect(membership.awarenessClients.size).toBe(0);
    expect(valkey.getLiveEntry(store.getClaimKey(ROOM_ID, 7))).toBeNull();
    expect(deliveries).toHaveLength(1);
    expect(readAwarenessUpdate(deliveries[0]!.events[0]!.update)).toEqual([
      { clientId: 7, clock: 2, state: null },
    ]);
  });

  test("when a socket loses ownership after TTL expiry, its next update forgets the client so later disconnect does not drop the new owner", async () => {
    const storeA: PostmortemAwarenessOwnershipStore =
      new PostmortemAwarenessOwnershipStore({
        getClient: () => {
          return valkey;
        },
        ttlMs: 10_000,
        refreshIntervalMs: 0,
      });
    const storeB: PostmortemAwarenessOwnershipStore =
      new PostmortemAwarenessOwnershipStore({
        getClient: () => {
          return valkey;
        },
        ttlMs: 10_000,
        refreshIntervalMs: 0,
      });
    PostmortemCollaboration.setAwarenessOwnershipStoreForTests(storeA);

    const socketA: PostmortemDocumentSocket = { id: "socket-a" };
    const membershipA: PostmortemDocumentMembership = membershipOf();
    PostmortemCollaboration.addMembership(socketA, membershipA);

    await PostmortemCollaboration.applyAwareness({
      socketId: socketA.id,
      membership: membershipA,
      update: awarenessOf([{ clientId: 7, clock: 1, cursor: 1 }]),
    });
    await PostmortemCollaboration.flushAll();
    deliveries = [];

    // TTL expires and Server B takes over client 7.
    jest.advanceTimersByTime(10_001);
    await storeB.claim(ROOM_ID, "socket-b", [
      { clientId: 7, clock: 2, state: { cursor: 2 } },
    ]);

    // Socket A's next update is refused and clears client 7 from membershipA.
    await PostmortemCollaboration.applyAwareness({
      socketId: socketA.id,
      membership: membershipA,
      update: awarenessOf([{ clientId: 7, clock: 3, cursor: 9 }]),
    });
    expect(membershipA.awarenessClients.size).toBe(0);

    // Socket A disconnects -> emits NO spurious "left" for client 7, and Valkey keeps socket-b.
    PostmortemCollaboration.removeMembership(socketA, ROOM_ID);
    await PostmortemCollaboration.flushAll();

    expect(deliveries).toEqual([]);
    expect(valkey.getLiveEntry(storeB.getClaimKey(ROOM_ID, 7))?.value).toBe(
      "socket-b",
    );
  });

  test("falls back safely when Valkey errors during applyAwareness", async () => {
    const store: PostmortemAwarenessOwnershipStore =
      new PostmortemAwarenessOwnershipStore({
        getClient: () => {
          return valkey;
        },
        refreshIntervalMs: 0,
      });
    PostmortemCollaboration.setAwarenessOwnershipStoreForTests(store);

    valkey.beforeEval = async (
      _call: FakeAwarenessValkeyEvalCall,
    ): Promise<void> => {
      throw new Error("Valkey unreachable");
    };

    const membership: PostmortemDocumentMembership = membershipOf();
    const ok: boolean = await PostmortemCollaboration.applyAwareness({
      socketId: "socket-1",
      membership: membership,
      update: awarenessOf([{ clientId: 7, clock: 1, cursor: 5 }]),
    });

    expect(ok).toBe(true);
    expect(Array.from(membership.awarenessClients.keys())).toEqual([7]);
    expect(logger.error).toHaveBeenCalled();

    await PostmortemCollaboration.flushAll();
    expect(deliveries).toHaveLength(1);
  });
});

describe("what leaves for a room", () => {
  beforeEach(() => {
    jest.useFakeTimers({ now: NOW, doNotFake: ["nextTick", "setImmediate"] });
  });

  test("is held for 40 ms, with what arrives meanwhile, then delivered to the room together", () => {
    const page: PageDocument = new PageDocument(1);

    PostmortemCollaboration.queueEvent({
      tenantId: TENANT_ID.toUpperCase(),
      incidentId: INCIDENT_ID.toUpperCase(),
      event: {
        kind: PostmortemDocumentEventKind.Update,
        update: page.type("One. "),
        exceptSocketId: "socket-1",
      },
    });

    jest.advanceTimersByTime(PostmortemCollaboration.DELIVERY_DELAY_MS - 1);

    PostmortemCollaboration.queueEvent({
      tenantId: TENANT_ID,
      incidentId: INCIDENT_ID,
      event: {
        kind: PostmortemDocumentEventKind.Update,
        update: page.type("Two."),
        exceptSocketId: "socket-1",
      },
    });

    expect(deliveries).toEqual([]);

    jest.advanceTimersByTime(1);

    expect(deliveries).toHaveLength(1);
    expect(deliveries[0]!.tenantId).toBe(TENANT_ID);
    expect(deliveries[0]!.incidentId).toBe(INCIDENT_ID);
    expect(deliveries[0]!.roomId).toBe(ROOM_ID);
    expect(deliveries[0]!.events).toHaveLength(1);
    expect(textOf([deliveries[0]!.events[0]!.update])).toBe("One. Two.");
  });

  test("each room's on its own", async () => {
    const page: PageDocument = new PageDocument(1);

    for (const incidentId of [INCIDENT_ID, OTHER_INCIDENT_ID]) {
      PostmortemCollaboration.queueEvent({
        tenantId: TENANT_ID,
        incidentId: incidentId,
        event: {
          kind: PostmortemDocumentEventKind.Update,
          update: page.type(incidentId),
          exceptSocketId: null,
        },
      });
    }

    await PostmortemCollaboration.flushAll();

    expect(
      deliveries
        .map((delivery: PostmortemDocumentDelivery): string => {
          return delivery.incidentId;
        })
        .sort(),
    ).toEqual([INCIDENT_ID, OTHER_INCIDENT_ID].sort());
  });

  test("a delivery that fails is logged, and the next one goes", async () => {
    jest
      .spyOn(Realtime, "deliverPostmortemDocumentEvents")
      .mockRejectedValueOnce(new Error("The cluster went away.") as never);

    const page: PageDocument = new PageDocument(1);

    PostmortemCollaboration.queueEvent({
      tenantId: TENANT_ID,
      incidentId: INCIDENT_ID,
      event: {
        kind: PostmortemDocumentEventKind.Update,
        update: page.type("Lost."),
        exceptSocketId: null,
      },
    });
    jest.advanceTimersByTime(PostmortemCollaboration.DELIVERY_DELAY_MS);
    await settlePromises();

    expect(logger.error).toHaveBeenCalled();

    PostmortemCollaboration.queueEvent({
      tenantId: TENANT_ID,
      incidentId: INCIDENT_ID,
      event: {
        kind: PostmortemDocumentEventKind.Update,
        update: page.type("Next."),
        exceptSocketId: null,
      },
    });
    jest.advanceTimersByTime(PostmortemCollaboration.DELIVERY_DELAY_MS);

    expect(deliveries).toHaveLength(1);
  });
});

describe("one delivery at a time per room (#12169)", () => {
  /*
   * Deliveries that take as long as a test says: each waits until the test
   * finishes it, and the most on their way at once is counted.
   */
  let finishes: Array<() => void>;
  let onTheirWay: number;
  let mostAtOnce: number;

  beforeEach(() => {
    jest.useFakeTimers({ now: NOW, doNotFake: ["nextTick", "setImmediate"] });
    finishes = [];
    onTheirWay = 0;
    mostAtOnce = 0;

    jest
      .spyOn(Realtime, "deliverPostmortemDocumentEvents")
      .mockImplementation((async (delivery: PostmortemDocumentDelivery) => {
        deliveries.push(delivery);
        onTheirWay++;
        mostAtOnce = Math.max(mostAtOnce, onTheirWay);

        await new Promise<void>((resolve: () => void): void => {
          finishes.push(resolve);
        });

        onTheirWay--;
      }) as never);
  });

  const typeInto: (
    page: PageDocument,
    text: string,
    incidentId?: string,
  ) => void = (
    page: PageDocument,
    text: string,
    incidentId: string = INCIDENT_ID,
  ): void => {
    PostmortemCollaboration.queueEvent({
      tenantId: TENANT_ID,
      incidentId: incidentId,
      event: {
        kind: PostmortemDocumentEventKind.Update,
        update: page.type(text),
        exceptSocketId: "socket-1",
      },
    });
  };

  const finishNext: () => Promise<void> = async (): Promise<void> => {
    finishes.shift()!();
    await settlePromises();
  };

  // Every edit the room was sent, applied in the order the deliveries left.
  const deliveredText: () => string = (): string => {
    return textOf(
      deliveries.flatMap(
        (delivery: PostmortemDocumentDelivery): Array<Uint8Array> => {
          return delivery.events.map(
            (event: PostmortemDocumentOutgoingEvent): Uint8Array => {
              return event.update;
            },
          );
        },
      ),
    );
  };

  test("what arrives while one is on its way waits for it, however long it takes, then leaves at once, merged", async () => {
    const page: PageDocument = new PageDocument(1);

    typeInto(page, "One. ");
    jest.advanceTimersByTime(PostmortemCollaboration.DELIVERY_DELAY_MS);
    expect(deliveries).toHaveLength(1);

    // Typed while the first is on its way: seconds, as a slow App server answers.
    typeInto(page, "Two. ");
    jest.advanceTimersByTime(PostmortemCollaboration.DELIVERY_DELAY_MS * 10);
    typeInto(page, "Three.");
    jest.advanceTimersByTime(5000);
    await settlePromises();

    expect(deliveries).toHaveLength(1);

    await finishNext();

    // The next left as the first was done - no wait of its own - with both edits.
    expect(deliveries).toHaveLength(2);
    expect(deliveries[1]!.roomId).toBe(ROOM_ID);
    expect(deliveries[1]!.events).toHaveLength(1);
    expect(deliveredText()).toBe("One. Two. Three.");

    await finishNext();

    expect(mostAtOnce).toBe(1);
    expect(finishes).toEqual([]);
  });

  test("once the room has sent everything, what comes next waits its 40 ms again", async () => {
    const page: PageDocument = new PageDocument(1);

    typeInto(page, "One.");
    jest.advanceTimersByTime(PostmortemCollaboration.DELIVERY_DELAY_MS);
    await finishNext();

    typeInto(page, " Two.");
    jest.advanceTimersByTime(PostmortemCollaboration.DELIVERY_DELAY_MS - 1);
    expect(deliveries).toHaveLength(1);

    jest.advanceTimersByTime(1);
    expect(deliveries).toHaveLength(2);

    await finishNext();
    expect(deliveredText()).toBe("One. Two.");
  });

  test("a room whose delivery takes long holds back only its own next, never another room's", async () => {
    const page: PageDocument = new PageDocument(1);
    const other: PageDocument = new PageDocument(2);

    typeInto(page, "Slow.");
    jest.advanceTimersByTime(PostmortemCollaboration.DELIVERY_DELAY_MS);

    typeInto(other, "Quick.", OTHER_INCIDENT_ID);
    jest.advanceTimersByTime(PostmortemCollaboration.DELIVERY_DELAY_MS);

    // The other room's first is on its way beside the slow one: two rooms, one each.
    expect(
      deliveries.map((delivery: PostmortemDocumentDelivery): string => {
        return delivery.incidentId;
      }),
    ).toEqual([INCIDENT_ID, OTHER_INCIDENT_ID]);

    // The other room's is done; its next goes, while the slow room's next waits.
    finishes.splice(1, 1)[0]!();
    await settlePromises();
    typeInto(other, " Again.", OTHER_INCIDENT_ID);
    typeInto(page, " Waits.");
    jest.advanceTimersByTime(PostmortemCollaboration.DELIVERY_DELAY_MS);

    expect(
      deliveries.map((delivery: PostmortemDocumentDelivery): string => {
        return delivery.incidentId;
      }),
    ).toEqual([INCIDENT_ID, OTHER_INCIDENT_ID, OTHER_INCIDENT_ID]);

    // The slow one done, its room's next leaves.
    await finishNext();
    expect(deliveries[3]!.incidentId).toBe(INCIDENT_ID);

    await finishNext();
    await finishNext();
  });

  test("flushing a room waits for the delivery on its way, and for what the room was handed meanwhile", async () => {
    const page: PageDocument = new PageDocument(1);

    typeInto(page, "One.");
    jest.advanceTimersByTime(PostmortemCollaboration.DELIVERY_DELAY_MS);
    typeInto(page, " Two.");

    let isFlushed: boolean = false;
    const flushed: Promise<void> = PostmortemCollaboration.flushAll().then(
      (): void => {
        isFlushed = true;
      },
    );

    await settlePromises();
    expect(isFlushed).toBe(false);
    expect(deliveries).toHaveLength(1);

    await finishNext();
    expect(deliveries).toHaveLength(2);
    expect(isFlushed).toBe(false);

    await finishNext();
    await flushed;

    expect(isFlushed).toBe(true);
    expect(deliveredText()).toBe("One. Two.");
  });

  test("a delivery that fails is logged, and what waited for it still leaves", async () => {
    const page: PageDocument = new PageDocument(1);

    jest
      .spyOn(Realtime, "deliverPostmortemDocumentEvents")
      .mockImplementationOnce((async (delivery: PostmortemDocumentDelivery) => {
        deliveries.push(delivery);

        await new Promise<void>(
          (_resolve: () => void, reject: (error: Error) => void): void => {
            finishes.push((): void => {
              reject(new Error("The cluster went away."));
            });
          },
        );
      }) as never);

    typeInto(page, "One.");
    jest.advanceTimersByTime(PostmortemCollaboration.DELIVERY_DELAY_MS);
    typeInto(page, " Two.");

    await finishNext();

    expect(logger.error).toHaveBeenCalledWith(expect.any(Error), {
      projectId: TENANT_ID,
    });
    expect(deliveries).toHaveLength(2);

    await finishNext();
  });

  test("five people typing for ten seconds, each delivery taking 300 ms: never two on their way at once, and every edit reaches the room", async () => {
    const pages: Array<PageDocument> = [1, 2, 3, 4, 5].map(
      (clientId: number): PageDocument => {
        return new PageDocument(clientId);
      },
    );
    const typed: Array<string> = pages.map((): string => {
      return "";
    });

    // A delivery answers 300 ms after it leaves, as an App server far away does.
    jest
      .spyOn(Realtime, "deliverPostmortemDocumentEvents")
      .mockImplementation((async (delivery: PostmortemDocumentDelivery) => {
        deliveries.push(delivery);
        onTheirWay++;
        mostAtOnce = Math.max(mostAtOnce, onTheirWay);

        await new Promise<void>((resolve: () => void): void => {
          setTimeout(resolve, 300);
        });

        onTheirWay--;
      }) as never);

    // Each of the five types a letter every 100 ms: 50 edits a second in all.
    for (let tick: number = 0; tick < 100; tick++) {
      pages.forEach((page: PageDocument, index: number): void => {
        const letter: string = String.fromCharCode(97 + ((tick + index) % 26));
        typed[index] += letter;

        PostmortemCollaboration.queueEvent({
          tenantId: TENANT_ID,
          incidentId: INCIDENT_ID,
          event: {
            kind: PostmortemDocumentEventKind.Update,
            update: page.type(letter),
            exceptSocketId: `socket-${index}`,
          },
        });
      });

      for (let step: number = 0; step < 10; step++) {
        jest.advanceTimersByTime(10);
        await settlePromises();
      }
    }

    // The last edits leave once the delivery on its way is done.
    for (let step: number = 0; step < 100; step++) {
      jest.advanceTimersByTime(10);
      await settlePromises();
    }

    expect(mostAtOnce).toBe(1);
    expect(onTheirWay).toBe(0);

    // Far fewer deliveries than edits: one every 300 ms or so, not 25 a second.
    expect(deliveries.length).toBeGreaterThan(10);
    expect(deliveries.length).toBeLessThanOrEqual(40);

    // Every page's edits, all of them, in what the room was sent.
    const room: Y.Doc = new Y.Doc();

    for (const delivery of deliveries) {
      for (const event of delivery.events) {
        Y.applyUpdate(room, event.update);
      }
    }

    const clocks: Map<number, number> = Y.decodeStateVector(
      Y.encodeStateVector(room),
    );

    pages.forEach((page: PageDocument, index: number): void => {
      // A page's clock is one per letter it typed: all of them arrived.
      expect(clocks.get(page.document.clientID)).toBe(typed[index]!.length);
    });

    expect(room.getText("t").toString()).toHaveLength(500);
  });
});

describe("an edit a page made", () => {
  let applied: Array<{
    incidentId: ObjectID;
    update: Uint8Array;
    userId: ObjectID | null;
    known?: PostmortemDocumentKnownState | undefined;
  }>;
  let writeBacks: Array<string>;

  beforeEach(() => {
    jest.useFakeTimers({ now: NOW, doNotFake: ["nextTick", "setImmediate"] });
    applied = [];
    writeBacks = [];

    jest
      .spyOn(IncidentPostmortemDocumentService, "applyUpdate")
      .mockImplementation((async (data: {
        incidentId: ObjectID;
        update: Uint8Array;
        userId: ObjectID | null;
        known?: PostmortemDocumentKnownState | undefined;
      }) => {
        applied.push(data);
        // The document held something new: an edit.
        return { isChanged: true, isFoldDue: false };
      }) as never);

    jest.spyOn(PostmortemCollaboration, "writeBack").mockImplementation((async (
      incidentId: string,
    ) => {
      writeBacks.push(incidentId);
    }) as never);

    jest
      .spyOn(PostmortemCollaboration, "settle")
      .mockResolvedValue(undefined as never);
  });

  test("is kept as its person's, sent to the others but not back, and written back once the edits settle", async () => {
    const page: PageDocument = new PageDocument(1);
    const update: Uint8Array = page.type("We were paged at 09:14 UTC.");

    await PostmortemCollaboration.applyEdit({
      socketId: "socket-1",
      membership: membershipOf(),
      update: update,
      userId: ALICE,
    });

    expect(applied).toEqual([
      {
        incidentId: new ObjectID(INCIDENT_ID),
        update: update,
        userId: new ObjectID(ALICE),
      },
    ]);

    jest.advanceTimersByTime(PostmortemCollaboration.DELIVERY_DELAY_MS);

    expect(deliveries).toHaveLength(1);
    expect(deliveries[0]!.events).toEqual([
      {
        kind: PostmortemDocumentEventKind.Update,
        update: update,
        exceptSocketId: "socket-1",
      },
    ]);

    expect(writeBacks).toEqual([]);
    jest.advanceTimersByTime(POSTMORTEM_WRITE_BACK_QUIET_MS);
    expect(writeBacks).toEqual([INCIDENT_ID]);
  });

  test("refused by the document: refused to the page, sent to nobody, nothing to write back", async () => {
    jest
      .spyOn(IncidentPostmortemDocumentService, "applyUpdate")
      .mockRejectedValue(
        new PostmortemDocumentRefusedException(
          PostmortemDocumentRefusal.TooLarge,
          "This edit is too large to keep.",
        ) as never,
      );

    const page: PageDocument = new PageDocument(1);

    await expect(
      PostmortemCollaboration.applyEdit({
        socketId: "socket-1",
        membership: membershipOf(),
        update: page.type("x".repeat(100)),
        userId: ALICE,
      }),
    ).rejects.toThrow(PostmortemDocumentRefusedException);

    jest.advanceTimersByTime(POSTMORTEM_EDITING_SESSION_IDLE_MS * 2);

    expect(deliveries).toEqual([]);
    expect(writeBacks).toEqual([]);
    expect(PostmortemCollaboration.settle).not.toHaveBeenCalled();
  });

  /*
   * A page joining sends back what the document holds already - deletions
   * it learnt from the server - and the document says nothing changed: no
   * edit to hand the others, nothing to write back (#12071).
   */
  test("one that changes nothing the document holds is sent to nobody, and nothing is written back", async () => {
    jest
      .spyOn(IncidentPostmortemDocumentService, "applyUpdate")
      .mockResolvedValue({ isChanged: false, isFoldDue: false } as never);

    const page: PageDocument = new PageDocument(1);

    await PostmortemCollaboration.applyEdit({
      socketId: "socket-1",
      membership: membershipOf(),
      update: page.type("Already there."),
      userId: ALICE,
    });

    jest.advanceTimersByTime(POSTMORTEM_EDITING_SESSION_IDLE_MS * 2);

    expect(deliveries).toEqual([]);
    expect(writeBacks).toEqual([]);
  });

  /*
   * What the server held as the page joined tells the page's first edit
   * since - what it sends back as it joins - from no edit; the edits after
   * it, it made (#12174).
   */
  test("the first since the page joined is told from no edit by what the server held then, the rest are not", async () => {
    const known: PostmortemDocumentKnownState = {
      stateVector: Y.encodeStateVector(new Y.Doc()),
      deleted: new Map<number, Array<number>>([[7, [0, 4]]]),
    };
    const membership: PostmortemDocumentMembership = {
      ...membershipOf(),
      known: known,
    };
    const page: PageDocument = new PageDocument(1);

    await PostmortemCollaboration.applyEdit({
      socketId: "socket-1",
      membership: membership,
      update: page.type("Hello."),
      userId: ALICE,
    });
    await PostmortemCollaboration.applyEdit({
      socketId: "socket-1",
      membership: membership,
      update: page.type(" Again."),
      userId: ALICE,
    });

    expect(applied).toHaveLength(2);
    expect(applied[0]!.known).toBe(known);
    expect(applied[1]!.known).toBeUndefined();
    expect(membership.known).toBeUndefined();
  });

  test("a first edit since the page joined that is refused is still the first", async () => {
    jest
      .spyOn(IncidentPostmortemDocumentService, "applyUpdate")
      .mockRejectedValueOnce(
        new PostmortemDocumentRefusedException(
          PostmortemDocumentRefusal.TooLarge,
          "This postmortem is too large to keep editing.",
        ) as never,
      );

    const known: PostmortemDocumentKnownState = {
      stateVector: Y.encodeStateVector(new Y.Doc()),
      deleted: new Map<number, Array<number>>(),
    };
    const membership: PostmortemDocumentMembership = {
      ...membershipOf(),
      known: known,
    };

    await expect(
      PostmortemCollaboration.applyEdit({
        socketId: "socket-1",
        membership: membership,
        update: new PageDocument(1).type("x"),
        userId: ALICE,
      }),
    ).rejects.toThrow(PostmortemDocumentRefusedException);

    expect(membership.known).toBe(known);
  });

  test("one that finds the edit log long has it folded, once at a time, without waiting for it", async () => {
    let finishFold: (() => void) | null = null;
    const folds: Array<string> = [];

    jest
      .spyOn(IncidentPostmortemDocumentService, "applyUpdate")
      .mockResolvedValue({ isChanged: true, isFoldDue: true } as never);
    jest
      .spyOn(IncidentPostmortemDocumentService, "compact")
      .mockImplementation((async (data: { incidentId: ObjectID }) => {
        folds.push(data.incidentId.toString());
        await new Promise<void>((resolve: () => void): void => {
          finishFold = resolve;
        });
        return true;
      }) as never);

    const page: PageDocument = new PageDocument(1);

    // The edit is answered while the fold is still on its way.
    await PostmortemCollaboration.applyEdit({
      socketId: "socket-1",
      membership: membershipOf(),
      update: page.type("a"),
      userId: ALICE,
    });
    await PostmortemCollaboration.applyEdit({
      socketId: "socket-1",
      membership: membershipOf(),
      update: page.type("b"),
      userId: ALICE,
    });

    expect(folds).toEqual([INCIDENT_ID]);

    // Done, the next long log is folded again.
    finishFold!();
    await Promise.resolve();
    await Promise.resolve();

    await PostmortemCollaboration.applyEdit({
      socketId: "socket-1",
      membership: membershipOf(),
      update: page.type("c"),
      userId: ALICE,
    });

    expect(folds).toEqual([INCIDENT_ID, INCIDENT_ID]);

    // The edits still leave for the room, and are written back.
    jest.advanceTimersByTime(PostmortemCollaboration.DELIVERY_DELAY_MS);
    expect(deliveries).toHaveLength(1);
    finishFold!();
  });

  test("a fold that fails is logged, and the next long log is folded again", async () => {
    jest
      .spyOn(IncidentPostmortemDocumentService, "applyUpdate")
      .mockResolvedValue({ isChanged: true, isFoldDue: true } as never);
    const fold: SpyInstance<typeof IncidentPostmortemDocumentService.compact> =
      jest
        .spyOn(IncidentPostmortemDocumentService, "compact")
        .mockRejectedValue(new Error("The database went away.") as never);
    const logged: SpyInstance<typeof logger.error> = jest
      .spyOn(logger, "error")
      .mockImplementation((() => {
        return undefined;
      }) as never);

    const page: PageDocument = new PageDocument(1);

    await PostmortemCollaboration.applyEdit({
      socketId: "socket-1",
      membership: membershipOf(),
      update: page.type("a"),
      userId: ALICE,
    });

    // The failure is caught on its own turn, after the edit was answered.
    await Promise.resolve();
    await Promise.resolve();
    await Promise.resolve();

    expect(logged).toHaveBeenCalledTimes(1);

    await PostmortemCollaboration.applyEdit({
      socketId: "socket-1",
      membership: membershipOf(),
      update: page.type("b"),
      userId: ALICE,
    });

    expect(fold).toHaveBeenCalledTimes(2);
  });
});

describe("writing back once the edits settle", () => {
  let writeBackTimes: Array<{ incidentId: string; at: number }>;
  let settleTimes: Array<{ incidentId: string; at: number }>;

  beforeEach(() => {
    jest.useFakeTimers({ now: NOW, doNotFake: ["nextTick", "setImmediate"] });
    writeBackTimes = [];
    settleTimes = [];

    jest.spyOn(PostmortemCollaboration, "writeBack").mockImplementation((async (
      incidentId: string,
    ) => {
      writeBackTimes.push({ incidentId: incidentId, at: Date.now() - NOW });
    }) as never);

    jest.spyOn(PostmortemCollaboration, "settle").mockImplementation((async (
      incidentId: ObjectID,
    ) => {
      settleTimes.push({
        incidentId: incidentId.toString(),
        at: Date.now() - NOW,
      });
    }) as never);
  });

  test("3 seconds after the last edit", () => {
    PostmortemCollaboration.scheduleWriteBack(INCIDENT_ID);

    jest.advanceTimersByTime(POSTMORTEM_WRITE_BACK_QUIET_MS - 1);
    expect(writeBackTimes).toEqual([]);

    jest.advanceTimersByTime(1);
    expect(writeBackTimes).toEqual([{ incidentId: INCIDENT_ID, at: 3000 }]);
  });

  test("each edit waits the 3 seconds again", () => {
    PostmortemCollaboration.scheduleWriteBack(INCIDENT_ID);
    jest.advanceTimersByTime(2000);
    PostmortemCollaboration.scheduleWriteBack(INCIDENT_ID);
    jest.advanceTimersByTime(2000);
    PostmortemCollaboration.scheduleWriteBack(INCIDENT_ID);
    jest.advanceTimersByTime(10_000);

    expect(writeBackTimes).toEqual([{ incidentId: INCIDENT_ID, at: 7000 }]);
  });

  test("typing that never stops is written back 20 seconds after it began, and again 20 after that", () => {
    // An edit every second for 45 seconds.
    for (let second: number = 0; second < 45; second++) {
      PostmortemCollaboration.scheduleWriteBack(INCIDENT_ID);
      jest.advanceTimersByTime(1000);
    }

    jest.advanceTimersByTime(POSTMORTEM_WRITE_BACK_QUIET_MS);

    expect(POSTMORTEM_WRITE_BACK_MAX_WAIT_MS).toBe(20_000);
    expect(
      writeBackTimes.map((writeBack: { at: number }): number => {
        return writeBack.at;
      }),
    ).toEqual([20_000, 40_000, 47_000]);
  });

  test("the incident is named in lower case, so two spellings are one postmortem", () => {
    PostmortemCollaboration.scheduleWriteBack(INCIDENT_ID.toUpperCase());
    jest.advanceTimersByTime(1000);
    PostmortemCollaboration.scheduleWriteBack(INCIDENT_ID);
    jest.advanceTimersByTime(POSTMORTEM_WRITE_BACK_QUIET_MS);

    expect(writeBackTimes).toEqual([{ incidentId: INCIDENT_ID, at: 4000 }]);
  });

  test("two postmortems are written back each on its own", () => {
    PostmortemCollaboration.scheduleWriteBack(INCIDENT_ID);
    jest.advanceTimersByTime(1000);
    PostmortemCollaboration.scheduleWriteBack(OTHER_INCIDENT_ID);
    jest.advanceTimersByTime(POSTMORTEM_WRITE_BACK_QUIET_MS);

    expect(writeBackTimes).toEqual([
      { incidentId: INCIDENT_ID, at: 3000 },
      { incidentId: OTHER_INCIDENT_ID, at: 4000 },
    ]);
  });

  test("the editing session is settled 2 minutes after the last edit, and a second later", () => {
    PostmortemCollaboration.scheduleWriteBack(INCIDENT_ID);
    jest.advanceTimersByTime(60_000);
    PostmortemCollaboration.scheduleWriteBack(INCIDENT_ID);

    jest.advanceTimersByTime(POSTMORTEM_EDITING_SESSION_IDLE_MS + 999);
    expect(settleTimes).toEqual([]);

    jest.advanceTimersByTime(1);
    expect(settleTimes).toEqual([
      {
        incidentId: INCIDENT_ID,
        at: 60_000 + POSTMORTEM_EDITING_SESSION_IDLE_MS + 1000,
      },
    ]);
  });

  test("a write-back that fails is logged, and the next edit is written back again", async () => {
    jest
      .spyOn(PostmortemCollaboration, "writeBack")
      .mockRejectedValueOnce(new Error("The database went away.") as never);

    PostmortemCollaboration.scheduleWriteBack(INCIDENT_ID);
    jest.advanceTimersByTime(POSTMORTEM_WRITE_BACK_QUIET_MS);
    await settlePromises();

    expect(logger.error).toHaveBeenCalled();
    expect(PostmortemCollaboration.writeBack).toHaveBeenCalledTimes(1);

    PostmortemCollaboration.scheduleWriteBack(INCIDENT_ID);
    jest.advanceTimersByTime(POSTMORTEM_WRITE_BACK_QUIET_MS);

    expect(PostmortemCollaboration.writeBack).toHaveBeenCalledTimes(2);
  });

  test("its timers never keep a stopping server alive", () => {
    const unrefTimer: (timer: unknown) => void = (
      PostmortemCollaboration as unknown as {
        unrefTimer: (timer: unknown) => void;
      }
    ).unrefTimer.bind(PostmortemCollaboration);
    const unref: Mock<() => void> = jest.fn<() => void>();

    // A Node timer is let go of ...
    unrefTimer({ unref: unref });
    expect(unref).toHaveBeenCalledTimes(1);

    // ... and a browser's, a number, is left as it is.
    expect((): void => {
      unrefTimer(7);
    }).not.toThrow();
  });
});

describe("the write-back", () => {
  test("a note written elsewhere, merged as it was written back: the room hears what changed", async () => {
    jest.useFakeTimers({ now: NOW, doNotFake: ["nextTick", "setImmediate"] });
    const merged: Uint8Array = new PageDocument(5).type("Merged.");

    jest
      .spyOn(IncidentPostmortemDocumentService, "writeBack")
      .mockResolvedValue({
        isNoteWritten: true,
        mergedUpdate: merged,
      } as never);
    jest.spyOn(IncidentService, "findOneById").mockImplementation((async () => {
      const incident: Incident = new Incident();
      incident.projectId = new ObjectID(TENANT_ID);
      return incident;
    }) as never);

    await PostmortemCollaboration.writeBack(INCIDENT_ID);
    await PostmortemCollaboration.flushAll();

    expect(deliveries).toHaveLength(1);
    expect(deliveries[0]!.roomId).toBe(ROOM_ID);
    expect(deliveries[0]!.events).toEqual([
      {
        kind: PostmortemDocumentEventKind.Update,
        update: merged,
        exceptSocketId: null,
      },
    ]);
  });

  test("nothing merged: the room hears nothing, and the incident is not read", async () => {
    jest
      .spyOn(IncidentPostmortemDocumentService, "writeBack")
      .mockResolvedValue({ isNoteWritten: true, mergedUpdate: null } as never);
    const read: SpyInstance<typeof IncidentService.findOneById> = jest.spyOn(
      IncidentService,
      "findOneById",
    );

    await PostmortemCollaboration.writeBack(INCIDENT_ID);
    await PostmortemCollaboration.flushAll();

    expect(deliveries).toEqual([]);
    expect(read).not.toHaveBeenCalled();
  });
});

describe("a note written elsewhere", () => {
  test("is merged into the document, and every page editing it hears what changed", async () => {
    const merged: Uint8Array = new PageDocument(5).type("From the API.");
    const merges: Array<{ incidentId: ObjectID; note: string }> = [];

    jest
      .spyOn(IncidentPostmortemDocumentService, "mergeNoteWrittenElsewhere")
      .mockImplementation((async (data: {
        incidentId: ObjectID;
        note: string;
      }) => {
        merges.push(data);
        return merged;
      }) as never);

    await PostmortemCollaboration.onNoteWrittenElsewhere({
      projectId: new ObjectID(TENANT_ID),
      incidentId: new ObjectID(INCIDENT_ID),
      note: "## From the API",
    });
    await PostmortemCollaboration.flushAll();

    expect(merges).toEqual([
      { incidentId: new ObjectID(INCIDENT_ID), note: "## From the API" },
    ]);
    // Every page hears it: it came from none of them.
    expect(deliveries[0]!.events).toEqual([
      {
        kind: PostmortemDocumentEventKind.Update,
        update: merged,
        exceptSocketId: null,
      },
    ]);
  });

  test("that changes nothing - or of a postmortem nobody opened - is heard by nobody", async () => {
    jest
      .spyOn(IncidentPostmortemDocumentService, "mergeNoteWrittenElsewhere")
      .mockResolvedValue(null as never);

    await PostmortemCollaboration.onNoteWrittenElsewhere({
      projectId: new ObjectID(TENANT_ID),
      incidentId: new ObjectID(INCIDENT_ID),
      note: "## Same",
    });
    await PostmortemCollaboration.flushAll();

    expect(deliveries).toEqual([]);
  });
});

describe("opening the document for a page", () => {
  const STATE: Uint8Array = Y.encodeStateAsUpdate(
    createYDocFromMarkdown("## Summary\n\nThe disk filled up."),
  );

  beforeEach(() => {
    jest
      .spyOn(IncidentPostmortemDocumentService, "openDocument")
      .mockResolvedValue({
        projectId: new ObjectID(TENANT_ID),
        state: STATE,
        mergedUpdate: null,
      } as never);
  });

  test("a page that holds nothing gets all of it, and the server's state vector", async () => {
    const opening: PostmortemDocumentOpening | null =
      await PostmortemCollaboration.openForPage({
        incidentId: INCIDENT_ID,
        stateVector: new Uint8Array([]),
      });

    expect(opening!.update).toBe(STATE);
    expect(Array.from(opening!.stateVector)).toEqual(
      Array.from(Y.encodeStateVectorFromUpdate(STATE)),
    );
    expect(opening!.mergedUpdate).toBeNull();
  });

  test("a page that holds some of it gets what it is missing only", async () => {
    const page: Y.Doc = new Y.Doc();
    Y.applyUpdate(page, STATE);
    page.getXmlFragment("default").insert(0, [new Y.XmlElement("paragraph")]);

    const opening: PostmortemDocumentOpening | null =
      await PostmortemCollaboration.openForPage({
        incidentId: INCIDENT_ID,
        stateVector: Y.encodeStateVector(page),
      });

    // It holds everything the server has: nothing more to apply.
    const before: Array<number> = Array.from(Y.encodeStateVector(page));
    Y.applyUpdate(page, opening!.update);
    expect(Array.from(Y.encodeStateVector(page))).toEqual(before);
    expect(opening!.update.byteLength).toBeLessThan(STATE.byteLength);

    // A page that holds nothing of it is sent all of it.
    const empty: Y.Doc = new Y.Doc();
    Y.applyUpdate(
      empty,
      (await PostmortemCollaboration.openForPage({
        incidentId: INCIDENT_ID,
        stateVector: Y.encodeStateVector(new Y.Doc()),
      }))!.update,
    );
    expect(empty.getXmlFragment("default").length).toBe(2);
  });

  test("a state vector that does not read gets the page all of it", async () => {
    const opening: PostmortemDocumentOpening | null =
      await PostmortemCollaboration.openForPage({
        incidentId: INCIDENT_ID,
        stateVector: new Uint8Array([255, 255, 255, 255]),
      });

    expect(opening!.update).toBe(STATE);
  });

  // For the page's edits: one that only sends back what it was given is no edit (#12174).
  test("says what the server held: its clocks, and what was deleted", async () => {
    const server: Y.Doc = new Y.Doc();
    Y.applyUpdate(server, STATE);
    server.getXmlFragment("default").delete(0, 1);
    const held: Uint8Array = Y.encodeStateAsUpdate(server);

    jest
      .spyOn(IncidentPostmortemDocumentService, "openDocument")
      .mockResolvedValue({
        projectId: new ObjectID(TENANT_ID),
        state: held,
        mergedUpdate: null,
      } as never);

    const page: Y.Doc = new Y.Doc();
    const opening: PostmortemDocumentOpening | null =
      await PostmortemCollaboration.openForPage({
        incidentId: INCIDENT_ID,
        stateVector: Y.encodeStateVector(page),
      });

    expect(Array.from(opening!.known.stateVector)).toEqual(
      Array.from(Y.encodeStateVectorFromUpdate(held)),
    );
    expect(opening!.known.deleted.size).toBeGreaterThan(0);

    // The page joins, and sends back everything it was given: no edit.
    Y.applyUpdate(page, opening!.update);
    expect(
      isKnownToDocument(
        Y.encodeStateAsUpdate(page, opening!.stateVector),
        opening!.known,
      ),
    ).toBe(true);

    // What it deletes then is an edit.
    const deletion: Array<Uint8Array> = [];
    page.on("update", (update: Uint8Array): void => {
      deletion.push(update);
    });
    page.getXmlFragment("default").delete(0, 1);
    expect(isKnownToDocument(deletion[0]!, opening!.known)).toBe(false);
  });

  test("the incident is gone: nothing to open", async () => {
    jest
      .spyOn(IncidentPostmortemDocumentService, "openDocument")
      .mockResolvedValue(null as never);

    await expect(
      PostmortemCollaboration.openForPage({
        incidentId: INCIDENT_ID,
        stateVector: new Uint8Array([]),
      }),
    ).resolves.toBeNull();
  });

  test("what a note written elsewhere changed as it opened is handed on, for the pages already in", async () => {
    const merged: Uint8Array = new PageDocument(5).type("Merged.");
    jest
      .spyOn(IncidentPostmortemDocumentService, "openDocument")
      .mockResolvedValue({
        projectId: new ObjectID(TENANT_ID),
        state: STATE,
        mergedUpdate: merged,
      } as never);

    const opening: PostmortemDocumentOpening | null =
      await PostmortemCollaboration.openForPage({
        incidentId: INCIDENT_ID,
        stateVector: new Uint8Array([]),
      });

    expect(opening!.mergedUpdate).toBe(merged);
  });
});

/*
 * A document whose second block mentions Alice and whose list mentions Bob,
 * as the editor writes a mention (a "mention" node, its person's id and
 * name).
 */
const mentioningDocument: () => Uint8Array = (): Uint8Array => {
  const document: DocumentNode = createDocument([
    {
      type: DocumentNodeType.Heading,
      attrs: { level: 2 },
      content: [createTextNode("Summary")],
    },
    {
      type: DocumentNodeType.Paragraph,
      content: [
        createTextNode("Root cause found by "),
        {
          type: DocumentNodeType.Mention,
          attrs: { id: ALICE.toUpperCase(), label: "Alice Example" },
        },
        createTextNode("."),
      ],
    },
    {
      type: DocumentNodeType.BulletList,
      content: [
        {
          type: DocumentNodeType.ListItem,
          content: [
            {
              type: DocumentNodeType.Paragraph,
              content: [
                createTextNode("Follow up with "),
                {
                  type: DocumentNodeType.Mention,
                  attrs: { id: BOB, label: "Bob" },
                },
              ],
            },
          ],
        },
      ],
    },
  ]);

  const yDoc: Y.Doc = new Y.Doc();
  applyDocumentToYFragment({
    fragment: getDocumentFragment(yDoc),
    document: document,
  });
  return Y.encodeStateAsUpdate(yDoc);
};

describe("the words around a mention", () => {
  test("are the block it is in, as plain text", () => {
    expect(getMentionContext(mentioningDocument(), [ALICE])).toBe(
      "Root cause found by @Alice Example.",
    );
  });

  test("a mention deep in a list gives the whole list", () => {
    expect(getMentionContext(mentioningDocument(), [BOB])).toBe(
      "Follow up with @Bob",
    );
  });

  test("of several people, the first mentioned in the document", () => {
    expect(getMentionContext(mentioningDocument(), [BOB, ALICE])).toBe(
      "Root cause found by @Alice Example.",
    );
  });

  test("ids in any case", () => {
    expect(getMentionContext(mentioningDocument(), [BOB.toUpperCase()])).toBe(
      "Follow up with @Bob",
    );
  });

  test("someone the document does not mention: no words", () => {
    expect(getMentionContext(mentioningDocument(), [CAROL])).toBe("");
    expect(getMentionContext(mentioningDocument(), [])).toBe("");
  });
});

/*
 * The people a closed session newly mentions, by who mentioned them
 * (#13703): never simply as whoever edited last.
 */
describe("who mentioned whom, once a session closes", () => {
  const DAVE: string = "d4444444-4444-4444-8444-44444444444d";

  test("each as the person whose edit mentioned them: one group each, in the order their first person comes", () => {
    expect(
      groupMentionsByAuthor({
        userIds: [CAROL, ALICE, DAVE],
        mentionedByUserIds: { [CAROL]: BOB, [ALICE]: DAVE, [DAVE]: BOB },
        editorUserIds: [new ObjectID(BOB), new ObjectID(DAVE)],
      }),
    ).toEqual([
      { mentionedByUserId: new ObjectID(BOB), userIds: [CAROL, DAVE] },
      { mentionedByUserId: new ObjectID(DAVE), userIds: [ALICE] },
    ]);
  });

  test("a person who mentioned themselves is in their own group, for the message to leave them out", () => {
    expect(
      groupMentionsByAuthor({
        userIds: [ALICE, BOB],
        mentionedByUserIds: { [ALICE]: BOB, [BOB]: BOB },
        editorUserIds: [new ObjectID(BOB)],
      }),
    ).toEqual([
      { mentionedByUserId: new ObjectID(BOB), userIds: [ALICE, BOB] },
    ]);
  });

  test("someone no edit said who mentioned: the session's one editor's, or no one's when it had several, or none", () => {
    expect(
      groupMentionsByAuthor({
        userIds: [CAROL],
        mentionedByUserIds: {},
        editorUserIds: [new ObjectID(BOB)],
      }),
    ).toEqual([{ mentionedByUserId: new ObjectID(BOB), userIds: [CAROL] }]);

    expect(
      groupMentionsByAuthor({
        userIds: [CAROL, DAVE],
        mentionedByUserIds: { [DAVE]: ALICE },
        editorUserIds: [new ObjectID(ALICE), new ObjectID(BOB)],
      }),
    ).toEqual([
      { mentionedByUserId: null, userIds: [CAROL] },
      { mentionedByUserId: new ObjectID(ALICE), userIds: [DAVE] },
    ]);

    expect(
      groupMentionsByAuthor({
        userIds: [CAROL],
        mentionedByUserIds: {},
        editorUserIds: [],
      }),
    ).toEqual([{ mentionedByUserId: null, userIds: [CAROL] }]);
  });

  test("one editor named twice is still the one editor", () => {
    expect(
      groupMentionsByAuthor({
        userIds: [CAROL],
        mentionedByUserIds: {},
        editorUserIds: [new ObjectID(BOB), new ObjectID(BOB.toUpperCase())],
      }),
    ).toEqual([{ mentionedByUserId: new ObjectID(BOB), userIds: [CAROL] }]);
  });

  test("an edit is believed only of someone who edited in the session", () => {
    expect(
      groupMentionsByAuthor({
        userIds: [CAROL],
        mentionedByUserIds: { [CAROL]: DAVE },
        editorUserIds: [new ObjectID(BOB)],
      }),
    ).toEqual([{ mentionedByUserId: new ObjectID(BOB), userIds: [CAROL] }]);

    expect(
      groupMentionsByAuthor({
        userIds: [CAROL],
        mentionedByUserIds: { [CAROL]: DAVE },
        editorUserIds: [new ObjectID(ALICE), new ObjectID(BOB)],
      }),
    ).toEqual([{ mentionedByUserId: null, userIds: [CAROL] }]);
  });

  test("ids in any case, each person as given", () => {
    expect(
      groupMentionsByAuthor({
        userIds: [CAROL.toUpperCase()],
        mentionedByUserIds: { [CAROL]: BOB.toUpperCase() },
        editorUserIds: [new ObjectID(ALICE), new ObjectID(BOB.toUpperCase())],
      }),
    ).toEqual([
      { mentionedByUserId: new ObjectID(BOB), userIds: [CAROL.toUpperCase()] },
    ]);
  });

  test("no one newly mentioned: no groups", () => {
    expect(
      groupMentionsByAuthor({
        userIds: [],
        mentionedByUserIds: { [CAROL]: BOB },
        editorUserIds: [new ObjectID(BOB)],
      }),
    ).toEqual([]);
  });
});

describe("settling an editing session", () => {
  const LAST_EDITOR: ObjectID = new ObjectID(BOB);
  let closeQuestions: Array<{
    incidentId: ObjectID;
    idleBefore: Date;
    mentionedUserIds: (state: Uint8Array) => Array<string>;
  }>;
  let closed: ClosedPostmortemEditingSession | null;
  let feedItems: Array<Record<string, unknown>>;
  let versions: Array<Record<string, unknown>>;
  let mentions: Array<Record<string, unknown>>;

  const session: (
    overrides?: Partial<ClosedPostmortemEditingSession>,
  ) => ClosedPostmortemEditingSession = (
    overrides: Partial<ClosedPostmortemEditingSession> = {},
  ): ClosedPostmortemEditingSession => {
    return {
      projectId: new ObjectID(TENANT_ID),
      incidentId: new ObjectID(INCIDENT_ID),
      markdown: "## Summary\n\nThe disk filled up.\n\nWe were paged.",
      markdownBefore: "## Summary\n\nThe disk filled up.",
      editorUserIds: [new ObjectID(ALICE), LAST_EDITOR],
      lastEditedByUserId: LAST_EDITOR,
      startedAt: new Date(NOW - 600_000),
      endedAt: new Date(NOW - 180_000),
      state: mentioningDocument(),
      mentionedUserIdsBefore: [],
      mentionedUserIds: [],
      mentionedByUserIds: {},
      ...overrides,
    };
  };

  beforeEach(() => {
    jest.useFakeTimers({ now: NOW, doNotFake: ["nextTick", "setImmediate"] });
    closeQuestions = [];
    closed = session();
    feedItems = [];
    versions = [];
    mentions = [];

    jest
      .spyOn(IncidentPostmortemDocumentService, "writeBack")
      .mockResolvedValue({ isNoteWritten: false, mergedUpdate: null } as never);

    jest
      .spyOn(IncidentPostmortemDocumentService, "closeEditingSession")
      .mockImplementation((async (data: {
        incidentId: ObjectID;
        idleBefore: Date;
        mentionedUserIds: (state: Uint8Array) => Array<string>;
      }) => {
        closeQuestions.push(data);
        return closed;
      }) as never);

    jest
      .spyOn(IncidentService, "writePostmortemNoteFeedItem")
      .mockImplementation((async (data: Record<string, unknown>) => {
        feedItems.push(data);
      }) as never);

    jest
      .spyOn(IncidentPostmortemVersionService, "keepEditingSessionVersion")
      .mockImplementation((async (data: Record<string, unknown>) => {
        versions.push(data);
      }) as never);

    jest
      .spyOn(PostmortemMentionNotifications, "notify")
      .mockImplementation((async (data: Record<string, unknown>) => {
        mentions.push(data);
        return [];
      }) as never);
  });

  test("writes back first, then closes the session idle for 2 minutes", async () => {
    closed = null;

    await PostmortemCollaboration.settle(new ObjectID(INCIDENT_ID));

    expect(IncidentPostmortemDocumentService.writeBack).toHaveBeenCalledWith({
      incidentId: new ObjectID(INCIDENT_ID),
    });
    expect(closeQuestions).toHaveLength(1);
    expect(closeQuestions[0]!.incidentId).toEqual(new ObjectID(INCIDENT_ID));
    expect(closeQuestions[0]!.idleBefore).toEqual(
      new Date(NOW - POSTMORTEM_EDITING_SESSION_IDLE_MS),
    );
    // Nothing closed: nothing said, nothing kept.
    expect(feedItems).toEqual([]);
    expect(versions).toEqual([]);
    expect(mentions).toEqual([]);
  });

  test("the people a session's document mentions are read from it", async () => {
    await PostmortemCollaboration.settle(new ObjectID(INCIDENT_ID));

    expect(closeQuestions[0]!.mentionedUserIds(mentioningDocument())).toEqual([
      ALICE,
      BOB,
    ]);
    expect(
      closeQuestions[0]!.mentionedUserIds(
        Y.encodeStateAsUpdate(createYDocFromMarkdown("## No one")),
      ),
    ).toEqual([]);
  });

  test("a session that changed the postmortem says so once in the feed, as its last editor, and is kept as a version", async () => {
    await PostmortemCollaboration.settle(new ObjectID(INCIDENT_ID));

    expect(feedItems).toEqual([
      {
        incidentId: new ObjectID(INCIDENT_ID),
        projectId: new ObjectID(TENANT_ID),
        note: "## Summary\n\nThe disk filled up.\n\nWe were paged.",
        userId: LAST_EDITOR,
      },
    ]);
    expect(versions).toEqual([
      {
        projectId: new ObjectID(TENANT_ID),
        incidentId: new ObjectID(INCIDENT_ID),
        markdown: "## Summary\n\nThe disk filled up.\n\nWe were paged.",
        editorUserIds: [new ObjectID(ALICE), LAST_EDITOR],
        lastEditedByUserId: LAST_EDITOR,
      },
    ]);
  });

  test("a session that left the postmortem as it found it says nothing and keeps nothing", async () => {
    closed = session({
      markdown: "## Summary",
      markdownBefore: "## Summary",
    });

    await PostmortemCollaboration.settle(new ObjectID(INCIDENT_ID));

    expect(feedItems).toEqual([]);
    expect(versions).toEqual([]);
  });

  test("a session with nobody named as its last editor says so as nobody in particular", async () => {
    closed = session({ lastEditedByUserId: null });

    await PostmortemCollaboration.settle(new ObjectID(INCIDENT_ID));

    expect(feedItems[0]!["userId"]).toBeUndefined();
  });

  test("the people it newly mentions are told as the person whose edit mentioned them, with the words around them", async () => {
    // Alice's edit mentioned Bob; Bob edited after her, and last (#13703).
    closed = session({
      mentionedUserIdsBefore: [ALICE],
      mentionedUserIds: [ALICE, BOB],
      mentionedByUserIds: { [BOB]: ALICE },
    });

    await PostmortemCollaboration.settle(new ObjectID(INCIDENT_ID));

    expect(mentions).toEqual([
      {
        projectId: new ObjectID(TENANT_ID),
        incidentId: new ObjectID(INCIDENT_ID),
        userIds: [BOB],
        mentionedByUserId: new ObjectID(ALICE),
        place: PostmortemMentionPlace.Postmortem,
        text: "Follow up with @Bob",
      },
    ]);
  });

  test("people mentioned by several: one message for each who mentioned someone, as them, with the words around their own mention", async () => {
    closed = session({
      editorUserIds: [new ObjectID(CAROL), LAST_EDITOR],
      mentionedUserIds: [ALICE, BOB],
      mentionedByUserIds: { [ALICE]: CAROL, [BOB]: BOB },
    });

    await PostmortemCollaboration.settle(new ObjectID(INCIDENT_ID));

    expect(mentions).toEqual([
      {
        projectId: new ObjectID(TENANT_ID),
        incidentId: new ObjectID(INCIDENT_ID),
        userIds: [ALICE],
        mentionedByUserId: new ObjectID(CAROL),
        place: PostmortemMentionPlace.Postmortem,
        text: "Root cause found by @Alice Example.",
      },
      {
        projectId: new ObjectID(TENANT_ID),
        incidentId: new ObjectID(INCIDENT_ID),
        // Bob's mention of himself: told as Bob, who is never told of his own.
        userIds: [BOB],
        mentionedByUserId: LAST_EDITOR,
        place: PostmortemMentionPlace.Postmortem,
        text: "Follow up with @Bob",
      },
    ]);
  });

  test("someone no edit said who mentioned, in a session of one editor: told as that editor", async () => {
    closed = session({
      editorUserIds: [LAST_EDITOR],
      mentionedUserIds: [ALICE],
      mentionedByUserIds: {},
    });

    await PostmortemCollaboration.settle(new ObjectID(INCIDENT_ID));

    expect(mentions).toHaveLength(1);
    expect(mentions[0]!["userIds"]).toEqual([ALICE]);
    expect(mentions[0]!["mentionedByUserId"]).toEqual(LAST_EDITOR);
  });

  test("someone no edit said who mentioned, in a session of several editors: told as no one in particular, never as its last editor", async () => {
    closed = session({
      editorUserIds: [new ObjectID(ALICE), LAST_EDITOR],
      mentionedUserIds: [CAROL],
      mentionedByUserIds: {},
    });

    await PostmortemCollaboration.settle(new ObjectID(INCIDENT_ID));

    expect(mentions).toHaveLength(1);
    expect(mentions[0]!["userIds"]).toEqual([CAROL]);
    expect(mentions[0]!["mentionedByUserId"]).toBeNull();
  });

  test("an edit is believed only of someone who edited in the session", async () => {
    // Carol did not edit in this session: what names her is left over.
    closed = session({
      editorUserIds: [new ObjectID(ALICE), LAST_EDITOR],
      mentionedUserIds: [BOB],
      mentionedByUserIds: { [BOB]: CAROL },
    });

    await PostmortemCollaboration.settle(new ObjectID(INCIDENT_ID));

    expect(mentions).toHaveLength(1);
    expect(mentions[0]!["mentionedByUserId"]).toBeNull();
  });

  test("one message failing: logged, and the others still sent", async () => {
    const told: Array<Array<string>> = [];
    jest
      .spyOn(PostmortemMentionNotifications, "notify")
      .mockImplementation((async (data: { userIds: Array<string> }) => {
        if (data.userIds.includes(ALICE)) {
          throw new Error("Email is down for Alice's message.");
        }

        told.push(data.userIds);
        return [];
      }) as never);
    closed = session({
      editorUserIds: [new ObjectID(CAROL), LAST_EDITOR],
      mentionedUserIds: [ALICE, BOB],
      mentionedByUserIds: { [ALICE]: CAROL, [BOB]: BOB },
    });

    await PostmortemCollaboration.settle(new ObjectID(INCIDENT_ID));

    expect(logger.error).toHaveBeenCalled();
    expect(told).toEqual([[BOB]]);
    expect(feedItems).toHaveLength(1);
    expect(versions).toHaveLength(1);
  });

  /*
   * The issue (#13703), end to end through the messages: User B pastes a
   * table that mentions User A, then User C and User B, and User A edits
   * after them, last. Each message names User B, and User B is sent
   * nothing for mentioning themselves.
   */
  describe("who is sent what", () => {
    const NAMES: Record<string, string> = {
      [ALICE]: "User A",
      [BOB]: "User B",
      [CAROL]: "User C",
    };
    const INCIDENT: string = "Incident INC-7 (Checkout is down)";
    let sent: Array<{ to: string; subject: string; message: string }>;

    // The table of the issue: the owner first, then the collaborators.
    const ownersTable: () => Uint8Array = (): Uint8Array => {
      const mention: (id: string) => DocumentNode = (
        id: string,
      ): DocumentNode => {
        return {
          type: DocumentNodeType.Mention,
          attrs: { id: id, label: NAMES[id]! },
        };
      };
      const cell: (
        type: DocumentNodeType,
        content: Array<DocumentNode>,
      ) => DocumentNode = (
        type: DocumentNodeType,
        content: Array<DocumentNode>,
      ): DocumentNode => {
        return {
          type: type,
          content: [{ type: DocumentNodeType.Paragraph, content: content }],
        };
      };

      const yDoc: Y.Doc = new Y.Doc();
      applyDocumentToYFragment({
        fragment: getDocumentFragment(yDoc),
        document: createDocument([
          {
            type: DocumentNodeType.Table,
            content: [
              {
                type: DocumentNodeType.TableRow,
                content: [
                  cell(DocumentNodeType.TableHeader, [createTextNode("Owner")]),
                  cell(DocumentNodeType.TableHeader, [
                    createTextNode("Collaborators"),
                  ]),
                ],
              },
              {
                type: DocumentNodeType.TableRow,
                content: [
                  cell(DocumentNodeType.TableCell, [mention(ALICE)]),
                  cell(DocumentNodeType.TableCell, [
                    mention(CAROL),
                    createTextNode(", "),
                    mention(BOB),
                  ]),
                ],
              },
            ],
          },
        ]),
      });
      return Y.encodeStateAsUpdate(yDoc);
    };

    beforeEach(() => {
      sent = [];

      // The messages themselves, not a stand-in for them.
      jest.spyOn(PostmortemMentionNotifications, "notify").mockRestore();

      jest
        .spyOn(TeamMemberService, "filterUsersToProjectMembers")
        .mockImplementation((async (data: { users: Array<User> }) => {
          return data.users;
        }) as never);
      jest
        .spyOn(PostmortemMentionNotifications, "canReadIncident")
        .mockResolvedValue(true as never);
      jest
        .spyOn(PostmortemMentionNotifications, "getPostmortemUrl")
        .mockResolvedValue("https://oneuptime.example.com/postmortem" as never);
      jest
        .spyOn(IncidentService, "findOneById")
        .mockImplementation((async () => {
          const incident: Incident = new Incident();
          incident._id = INCIDENT_ID;
          incident.title = "Checkout is down";
          incident.incidentNumberWithPrefix = "INC-7";
          return incident;
        }) as never);
      jest
        .spyOn(ProjectService, "findOneById")
        .mockImplementation((async () => {
          const project: Project = new Project();
          project.name = "Storefront";
          return project;
        }) as never);
      jest.spyOn(UserService, "findOneById").mockImplementation((async (data: {
        id: ObjectID;
      }) => {
        const user: User = new User();
        user._id = data.id.toString();
        user.name = new Name(NAMES[data.id.toString()]!);
        user.email = new Email(`${data.id.toString()}@example.com`);
        return user;
      }) as never);
      jest
        .spyOn(UserNotificationSettingService, "ensureSettingExistsForUser")
        .mockResolvedValue(undefined as never);
      jest
        .spyOn(UserNotificationSettingService, "sendUserNotification")
        .mockImplementation((async (data: {
          userId: ObjectID;
          emailEnvelope: { subject?: string; vars?: Record<string, string> };
        }) => {
          sent.push({
            to: data.userId.toString(),
            subject: data.emailEnvelope.subject || "",
            message: data.emailEnvelope.vars?.["message"] || "",
          });
        }) as never);
    });

    test("User B's mentions are sent as User B, though User A edited last, and User B is sent nothing for their own", async () => {
      closed = session({
        editorUserIds: [new ObjectID(BOB), new ObjectID(ALICE)],
        lastEditedByUserId: new ObjectID(ALICE),
        state: ownersTable(),
        mentionedUserIds: [ALICE, CAROL, BOB],
        mentionedByUserIds: { [ALICE]: BOB, [CAROL]: BOB, [BOB]: BOB },
      });

      await PostmortemCollaboration.settle(new ObjectID(INCIDENT_ID));

      expect(
        sent.map((message: { to: string; subject: string }) => {
          return { to: message.to, subject: message.subject };
        }),
      ).toEqual([
        {
          to: ALICE,
          subject: `User B mentioned you in the postmortem of ${INCIDENT}`,
        },
        {
          to: CAROL,
          subject: `User B mentioned you in the postmortem of ${INCIDENT}`,
        },
      ]);
      // With the words around the mention: the table that mentions them.
      expect(sent[0]!.message).toContain("@User A");
    });

    test("people mentioned by different people: each sent the name of the one who mentioned them", async () => {
      closed = session({
        editorUserIds: [new ObjectID(CAROL), new ObjectID(BOB)],
        lastEditedByUserId: new ObjectID(BOB),
        state: ownersTable(),
        mentionedUserIds: [ALICE, CAROL],
        mentionedByUserIds: { [ALICE]: CAROL, [CAROL]: BOB },
      });

      await PostmortemCollaboration.settle(new ObjectID(INCIDENT_ID));

      expect(
        sent.map((message: { to: string; subject: string }) => {
          return { to: message.to, subject: message.subject };
        }),
      ).toEqual([
        {
          to: ALICE,
          subject: `User C mentioned you in the postmortem of ${INCIDENT}`,
        },
        {
          to: CAROL,
          subject: `User B mentioned you in the postmortem of ${INCIDENT}`,
        },
      ]);
    });

    test("someone no one can be named for: sent as Someone, never as another editor", async () => {
      closed = session({
        editorUserIds: [new ObjectID(BOB), new ObjectID(ALICE)],
        lastEditedByUserId: new ObjectID(ALICE),
        state: ownersTable(),
        mentionedUserIds: [CAROL],
        mentionedByUserIds: {},
      });

      await PostmortemCollaboration.settle(new ObjectID(INCIDENT_ID));

      expect(
        sent.map((message: { to: string; subject: string }) => {
          return { to: message.to, subject: message.subject };
        }),
      ).toEqual([
        {
          to: CAROL,
          subject: `Someone mentioned you in the postmortem of ${INCIDENT}`,
        },
      ]);
    });
  });

  test("people it mentioned before are not told again, even by a session that changed nothing else", async () => {
    closed = session({
      markdown: "## Summary",
      markdownBefore: "## Summary",
      mentionedUserIdsBefore: [ALICE, BOB],
      mentionedUserIds: [ALICE, BOB],
    });

    await PostmortemCollaboration.settle(new ObjectID(INCIDENT_ID));

    expect(mentions).toEqual([]);
  });

  test("telling them fails: logged, and the feed and the version still written", async () => {
    jest
      .spyOn(PostmortemMentionNotifications, "notify")
      .mockRejectedValue(new Error("Email is down.") as never);
    closed = session({ mentionedUserIds: [BOB] });

    await PostmortemCollaboration.settle(new ObjectID(INCIDENT_ID));

    expect(logger.error).toHaveBeenCalled();
    expect(feedItems).toHaveLength(1);
    expect(versions).toHaveLength(1);
  });

  test("a write-back merged a note written elsewhere: the room hears it before the session closes", async () => {
    const merged: Uint8Array = new PageDocument(5).type("Merged.");
    jest
      .spyOn(IncidentPostmortemDocumentService, "writeBack")
      .mockResolvedValue({
        isNoteWritten: true,
        mergedUpdate: merged,
      } as never);
    jest.spyOn(IncidentService, "findOneById").mockImplementation((async () => {
      const incident: Incident = new Incident();
      incident.projectId = new ObjectID(TENANT_ID);
      return incident;
    }) as never);
    closed = null;

    await PostmortemCollaboration.settle(new ObjectID(INCIDENT_ID));
    await PostmortemCollaboration.flushAll();

    expect(deliveries).toHaveLength(1);
    expect(bytesToBase64(deliveries[0]!.events[0]!.update)).toBe(
      bytesToBase64(merged),
    );
  });
});

describe("for the tests", () => {
  test("forgetting everything stops every timer and holds nothing", async () => {
    jest.useFakeTimers({ now: NOW, doNotFake: ["nextTick", "setImmediate"] });
    const writeBack: SpyInstance<typeof PostmortemCollaboration.writeBack> =
      jest
        .spyOn(PostmortemCollaboration, "writeBack")
        .mockResolvedValue(undefined as never);
    const socket: PostmortemDocumentSocket = { id: "socket-1" };

    PostmortemCollaboration.addMembership(socket, membershipOf());
    PostmortemCollaboration.queueEvent({
      tenantId: TENANT_ID,
      incidentId: INCIDENT_ID,
      event: {
        kind: PostmortemDocumentEventKind.Update,
        update: new PageDocument(1).type("Held."),
        exceptSocketId: null,
      },
    });
    PostmortemCollaboration.scheduleWriteBack(INCIDENT_ID);

    PostmortemCollaboration.resetForTests();
    jest.advanceTimersByTime(POSTMORTEM_EDITING_SESSION_IDLE_MS * 2);
    await PostmortemCollaboration.flushAll();

    expect(deliveries).toEqual([]);
    expect(writeBack).not.toHaveBeenCalled();
    expect(PostmortemCollaboration.getMemberships(socket)).toEqual([]);
  });
});
