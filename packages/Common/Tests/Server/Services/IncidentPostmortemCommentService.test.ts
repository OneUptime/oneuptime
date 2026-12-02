import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import Incident from "../../../Models/DatabaseModels/Incident";
import IncidentPostmortemComment from "../../../Models/DatabaseModels/IncidentPostmortemComment";
import User from "../../../Models/DatabaseModels/User";
import IncidentPostmortemCommentService, {
  MAX_POSTMORTEM_COMMENT_LENGTH,
  MAX_POSTMORTEM_COMMENT_MENTIONS,
  MAX_POSTMORTEM_COMMENT_QUOTE_LENGTH,
  normalizeCommentNote,
  normalizeQuotedText,
  readMentionedUserIds,
} from "../../../Server/Services/IncidentPostmortemCommentService";
import TeamMemberService from "../../../Server/Services/TeamMemberService";
import DatabaseRequestType from "../../../Server/Types/BaseDatabase/DatabaseRequestType";
import CreateBy from "../../../Server/Types/Database/CreateBy";
import DeleteBy from "../../../Server/Types/Database/DeleteBy";
import FindBy from "../../../Server/Types/Database/FindBy";
import {
  OnCreate,
  OnDelete,
  OnFind,
  OnUpdate,
} from "../../../Server/Types/Database/Hooks";
import ColumnPermissions from "../../../Server/Types/Database/Permissions/ColumnPermission";
import UpdateBy from "../../../Server/Types/Database/UpdateBy";
import ProjectReferenceCheck from "../../../Server/Utils/Database/ProjectReferenceCheck";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import BadDataException from "../../../Types/Exception/BadDataException";
import NotAuthorizedException from "../../../Types/Exception/NotAuthorizedException";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import Permission, { UserPermission } from "../../../Types/Permission";

/*
 * THE COMMENTS ON A POSTMORTEM (#12073), as their hooks keep them:
 *
 *   - a comment has some words, at most 10,000 characters; the words of a
 *     thread it quotes are cut to 2,000;
 *   - a reply answers the first comment of a thread on the same incident,
 *     quotes nothing, and is never resolved on its own;
 *   - what a comment says, and whom it mentions, is changed by its writer
 *     alone; it is deleted by its writer, or by the project's owners and
 *     admins;
 *   - resolving a thread writes who and when, reopening it clears them;
 *   - the people a comment mentions are ids, each once, at most 25, only
 *     members of the project, never its writer - and they are told only when
 *     someone is mentioned who was not told yet.
 *
 * No database: the hooks are called as DatabaseService calls them, the
 * rows they read stood in for.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const INCIDENT_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const OTHER_INCIDENT_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-000000000002",
);
const THREAD_ID: ObjectID = new ObjectID(
  "33333333-3333-4333-8333-333333333333",
);
const REPLY_ID: ObjectID = new ObjectID("33333333-3333-4333-8333-000000000002");

const MAYA: string = "aaaaaaaa-aaaa-4aaa-8aaa-000000000001";
const ANA: string = "aaaaaaaa-aaaa-4aaa-8aaa-000000000002";
const LEO: string = "aaaaaaaa-aaaa-4aaa-8aaa-000000000003";
const OUTSIDER: string = "aaaaaaaa-aaaa-4aaa-8aaa-000000000009";
const NOW: Date = new Date("2026-12-02T12:00:00.000Z");

type Hooks = {
  onBeforeFind: (
    findBy: FindBy<IncidentPostmortemComment>,
  ) => Promise<OnFind<IncidentPostmortemComment>>;
  onBeforeCreate: (
    createBy: CreateBy<IncidentPostmortemComment>,
  ) => Promise<OnCreate<IncidentPostmortemComment>>;
  onBeforeUpdate: (
    updateBy: UpdateBy<IncidentPostmortemComment>,
  ) => Promise<OnUpdate<IncidentPostmortemComment>>;
  onUpdatePermitted: (
    updateBy: UpdateBy<IncidentPostmortemComment>,
  ) => Promise<void>;
  onBeforeDelete: (
    deleteBy: DeleteBy<IncidentPostmortemComment>,
  ) => Promise<OnDelete<IncidentPostmortemComment>>;
};

const hooks: Hooks = IncidentPostmortemCommentService as unknown as Hooks;

// A permission row of the project, as a request's props carry it.
const permissionRow: (permission: Permission) => UserPermission = (
  permission: Permission,
): UserPermission => {
  return {
    _type: "UserPermission",
    permission: permission,
    labelIds: [],
    isBlockPermission: false,
  };
};

// A member of the project, holding these permissions in it.
const propsOf: (
  userId: string,
  permissions?: Array<Permission>,
) => DatabaseCommonInteractionProps = (
  userId: string,
  permissions: Array<Permission> = [Permission.ProjectMember],
): DatabaseCommonInteractionProps => {
  return {
    userId: new ObjectID(userId),
    tenantId: PROJECT_ID,
    userTenantAccessPermission: {
      [PROJECT_ID.toString()]: {
        _type: "UserTenantAccessPermission",
        projectId: PROJECT_ID,
        permissions: permissions.map(permissionRow),
        isBlockPermission: false,
      },
    },
  } as unknown as DatabaseCommonInteractionProps;
};

// The project's members, as TeamMemberService reads them.
let projectMembers: Set<string>;
let membershipQuestions: Array<Array<string>>;

// The comment a reply answers, as the hook reads it; null when there is none.
let thread: IncidentPostmortemComment | null;
let threadQueries: Array<JSONObject>;

// The rows an update or delete would write, as the hooks read them.
let heldRows: Array<IncidentPostmortemComment>;
let heldReads: number;

const comment: (
  overrides?: Partial<IncidentPostmortemComment>,
) => IncidentPostmortemComment = (
  overrides: Partial<IncidentPostmortemComment> = {},
): IncidentPostmortemComment => {
  const model: IncidentPostmortemComment = new IncidentPostmortemComment();
  model.projectId = PROJECT_ID;
  model.incidentId = INCIDENT_ID;
  model.note = "Is this the real root cause?";
  Object.assign(model, overrides);
  return model;
};

beforeEach(() => {
  jest.useFakeTimers({ now: NOW, doNotFake: ["nextTick", "setImmediate"] });

  projectMembers = new Set<string>([MAYA, ANA, LEO]);
  membershipQuestions = [];
  thread = comment({
    _id: THREAD_ID.toString(),
    createdByUserId: new ObjectID(ANA),
  });
  threadQueries = [];
  heldRows = [];
  heldReads = 0;

  jest
    .spyOn(ProjectReferenceCheck, "validateCreate")
    .mockResolvedValue(undefined as never);
  jest
    .spyOn(ProjectReferenceCheck, "validateUpdate")
    .mockResolvedValue(undefined as never);

  jest
    .spyOn(TeamMemberService, "filterUsersToProjectMembers")
    .mockImplementation((async (data: {
      projectId: ObjectID;
      users: Array<User>;
    }) => {
      membershipQuestions.push(
        data.users.map((user: User): string => {
          return user.id!.toString();
        }),
      );
      expect(data.projectId.toString()).toBe(PROJECT_ID.toString());

      return data.users.filter((user: User): boolean => {
        return projectMembers.has(user.id!.toString());
      });
    }) as never);

  jest
    .spyOn(IncidentPostmortemCommentService, "findOneBy")
    .mockImplementation((async (data: { query: JSONObject }) => {
      threadQueries.push(data.query);
      return thread;
    }) as never);

  jest
    .spyOn(
      IncidentPostmortemCommentService as unknown as {
        findRowsAndHoldUpdateToThem: () => void;
      },
      "findRowsAndHoldUpdateToThem",
    )
    .mockImplementation((async () => {
      heldReads++;
      return heldRows;
    }) as never);

  jest
    .spyOn(
      IncidentPostmortemCommentService as unknown as {
        findRowsAndHoldDeleteToThem: () => void;
      },
      "findRowsAndHoldDeleteToThem",
    )
    .mockImplementation((async () => {
      heldReads++;
      return heldRows;
    }) as never);
});

afterEach(() => {
  jest.useRealTimers();
  jest.restoreAllMocks();
});

describe("what a comment says", () => {
  test("is kept trimmed", () => {
    expect(normalizeCommentNote("  Is this the real root cause?\n")).toBe(
      "Is this the real root cause?",
    );
  });

  test("is never nothing, and says what to do instead", () => {
    for (const value of ["", "   \n ", undefined, null, 42, { note: "x" }]) {
      expect(() => {
        return normalizeCommentNote(value);
      }).toThrow(
        new BadDataException(
          "A comment needs some words. Write what you want to say, then post it.",
        ),
      );
    }
  });

  test("is at most 10,000 characters", () => {
    expect(MAX_POSTMORTEM_COMMENT_LENGTH).toBe(10000);
    expect(normalizeCommentNote("x".repeat(10000))).toHaveLength(10000);
    // What counts is what is kept: the spaces around it are not.
    expect(normalizeCommentNote(` ${"x".repeat(10000)} `)).toHaveLength(10000);

    expect(() => {
      return normalizeCommentNote("x".repeat(10001));
    }).toThrow(
      "This comment is longer than 10000 characters. Shorten it, or split it into replies.",
    );
  });
});

describe("the words a thread quotes", () => {
  test("are kept trimmed", () => {
    expect(normalizeQuotedText("  the primary ran out of disk  ")).toBe(
      "the primary ran out of disk",
    );
  });

  test("none, or nothing but spaces, is no quote", () => {
    for (const value of ["", "   ", undefined, null, 42, ["quote"]]) {
      expect(normalizeQuotedText(value)).toBeNull();
    }
  });

  test("are cut to 2,000 characters, the cut marked", () => {
    expect(MAX_POSTMORTEM_COMMENT_QUOTE_LENGTH).toBe(2000);
    expect(normalizeQuotedText("q".repeat(2000))).toBe("q".repeat(2000));

    const cut: string | null = normalizeQuotedText("q".repeat(5000));

    expect(cut).toHaveLength(2000);
    expect(cut).toBe(`${"q".repeat(1999)}…`);
  });
});

describe("the people a comment says it mentions", () => {
  test("are ids, each once, in lower case, in the order given", () => {
    expect(
      readMentionedUserIds([ANA.toUpperCase(), ` ${LEO} `, ANA, MAYA]),
    ).toEqual([ANA, LEO, MAYA]);
  });

  test("may be given as the people themselves, by their _id", () => {
    expect(readMentionedUserIds([{ _id: ANA }, { _id: LEO }, LEO])).toEqual([
      ANA,
      LEO,
    ]);
  });

  test("none given is nobody", () => {
    expect(readMentionedUserIds(undefined)).toEqual([]);
    expect(readMentionedUserIds(null)).toEqual([]);
    expect(readMentionedUserIds([])).toEqual([]);
  });

  test("anything that is not a list of ids is refused", () => {
    for (const value of [
      ANA,
      { ids: [ANA] },
      42,
      [ANA, "not-an-id"],
      [ANA, null],
      [{ id: ANA }],
      [{ _id: "not-an-id" }],
    ]) {
      expect(() => {
        return readMentionedUserIds(value);
      }).toThrow(
        "Mentioned User IDs must be a list of the IDs of the people the comment mentions.",
      );
    }
  });

  test("are at most 25 people, counted once each", () => {
    expect(MAX_POSTMORTEM_COMMENT_MENTIONS).toBe(25);

    const people: Array<string> = [];

    for (let index: number = 0; index < 26; index++) {
      people.push(`aaaaaaaa-aaaa-4aaa-8aaa-${String(index).padStart(12, "0")}`);
    }

    // 25 people, one of them twice: 25.
    expect(
      readMentionedUserIds([...people.slice(0, 25), people[0]]),
    ).toHaveLength(25);

    expect(() => {
      return readMentionedUserIds(people);
    }).toThrow(
      "A comment mentions at most 25 people. Mention fewer, or post another comment.",
    );
  });
});

describe("a comment, as it is posted", () => {
  const post: (
    data: IncidentPostmortemComment,
    props?: DatabaseCommonInteractionProps,
  ) => Promise<IncidentPostmortemComment> = async (
    data: IncidentPostmortemComment,
    props: DatabaseCommonInteractionProps = propsOf(MAYA),
  ): Promise<IncidentPostmortemComment> => {
    await hooks.onBeforeCreate({ data: data, props: props });
    return data;
  };

  test("its words trimmed, its quote trimmed, open", async () => {
    const posted: IncidentPostmortemComment = await post(
      comment({
        note: "  Is this the real root cause?  ",
        quotedText: "  the primary ran out of disk ",
        isResolved: true,
      }),
    );

    expect(posted.note).toBe("Is this the real root cause?");
    expect(posted.quotedText).toBe("the primary ran out of disk");
    // A thread starts open, whatever was asked.
    expect(posted.isResolved).toBe(false);
  });

  test("with no words is refused", async () => {
    await expect(post(comment({ note: "   " }))).rejects.toThrow(
      "A comment needs some words.",
    );
  });

  test("a blank quote is no quote", async () => {
    const posted: IncidentPostmortemComment = await post(
      comment({ quotedText: "   " }),
    );

    expect(posted.quotedText).toBeNull();
  });

  test("the people it mentions: members of the project only, never its writer, told next", async () => {
    const posted: IncidentPostmortemComment = await post(
      comment({
        mentionedUserIds: [ANA.toUpperCase(), MAYA, OUTSIDER, LEO, ANA],
      }),
    );

    expect(posted.mentionedUserIds).toEqual([ANA, LEO]);
    expect(posted.notifiedUserIds).toEqual([]);
    expect(posted.isMentionNotificationPending).toBe(true);
    // Maya wrote it: she is not even asked about.
    expect(membershipQuestions).toEqual([[ANA, OUTSIDER, LEO]]);
  });

  test("mentioning nobody - or only themselves, or only people outside the project - tells nobody", async () => {
    for (const mentioned of [[], [MAYA], [OUTSIDER]]) {
      const posted: IncidentPostmortemComment = await post(
        comment({ mentionedUserIds: mentioned }),
      );

      expect(posted.mentionedUserIds).toEqual([]);
      expect(posted.isMentionNotificationPending).toBe(false);
    }

    // Only the outsider was asked about: nobody else was a candidate.
    expect(membershipQuestions).toEqual([[OUTSIDER]]);
  });

  test("mentions that are no ids, or too many, are refused", async () => {
    await expect(
      post(comment({ mentionedUserIds: ["not-an-id"] })),
    ).rejects.toThrow("Mentioned User IDs must be a list");
  });

  test("posted as OneUptime, with nobody signed in, keeps every member it mentions", async () => {
    const posted: IncidentPostmortemComment = await post(
      comment({ mentionedUserIds: [MAYA, ANA] }),
      { isRoot: true, tenantId: PROJECT_ID },
    );

    expect(posted.mentionedUserIds).toEqual([MAYA, ANA]);
  });

  test("the project is the comment's, or else the request's", async () => {
    const data: IncidentPostmortemComment = comment({
      mentionedUserIds: [ANA],
    });
    delete data.projectId;

    const posted: IncidentPostmortemComment = await post(data);

    expect(posted.mentionedUserIds).toEqual([ANA]);
  });

  describe("a reply", () => {
    test("answers the first comment of a thread on the same incident, and quotes nothing", async () => {
      const posted: IncidentPostmortemComment = await post(
        comment({
          threadId: THREAD_ID,
          quotedText: "a reply quotes nothing",
          isResolved: true,
        }),
      );

      expect(posted.threadId?.toString()).toBe(THREAD_ID.toString());
      expect(posted.quotedText).toBeNull();
      expect(posted.isResolved).toBe(false);
      // Read as OneUptime, in the comment's own project.
      expect(threadQueries).toEqual([
        { _id: THREAD_ID.toString(), projectId: PROJECT_ID },
      ]);
    });

    test("may name its thread as the comment itself, by its _id, and clears the relation", async () => {
      const posted: IncidentPostmortemComment = await post(
        comment({
          thread: { _id: THREAD_ID.toString() } as IncidentPostmortemComment,
        }),
      );

      expect(posted.threadId?.toString()).toBe(THREAD_ID.toString());
      expect(posted.thread).toBeUndefined();
    });

    test("may name its incident as the relation itself, by its _id", async () => {
      const data: IncidentPostmortemComment = comment({
        threadId: THREAD_ID,
        incident: { _id: INCIDENT_ID.toString() } as Incident,
      });
      delete data.incidentId;

      const posted: IncidentPostmortemComment = await post(data);

      expect(posted.incidentId?.toString()).toBe(INCIDENT_ID.toString());
    });

    test("with conflicting threadId and thread is refused", async () => {
      await expect(
        post(
          comment({
            threadId: THREAD_ID,
            thread: { _id: REPLY_ID.toString() } as IncidentPostmortemComment,
          }),
        ),
      ).rejects.toThrow("Conflicting Thread references were provided.");
    });

    test("with conflicting incidentId and incident is refused", async () => {
      await expect(
        post(
          comment({
            threadId: THREAD_ID,
            incidentId: INCIDENT_ID,
            incident: { _id: OTHER_INCIDENT_ID.toString() } as Incident,
          }),
        ),
      ).rejects.toThrow("Conflicting Incident references were provided.");
    });

    test("to a comment that is not there is refused", async () => {
      thread = null;

      await expect(post(comment({ threadId: THREAD_ID }))).rejects.toThrow(
        "This reply answers a comment that is not the start of a thread. Reply to the first comment of the thread.",
      );
    });

    test("to another reply is refused: threads are one level deep", async () => {
      thread = comment({ _id: REPLY_ID.toString(), threadId: THREAD_ID });

      await expect(post(comment({ threadId: REPLY_ID }))).rejects.toThrow(
        "This reply answers a comment that is not the start of a thread.",
      );
    });

    test("on another incident's postmortem than its thread is refused", async () => {
      thread = comment({
        _id: THREAD_ID.toString(),
        incidentId: OTHER_INCIDENT_ID,
      });

      await expect(post(comment({ threadId: THREAD_ID }))).rejects.toThrow(
        "This reply is on another incident's postmortem than the comment it answers. Reply on the same postmortem.",
      );
    });

    test("the same incident written in another case is the same incident", async () => {
      thread = comment({
        _id: THREAD_ID.toString(),
        incidentId: new ObjectID(INCIDENT_ID.toString().toUpperCase()),
      });

      await expect(
        post(comment({ threadId: THREAD_ID })),
      ).resolves.toBeDefined();
    });
  });
});

describe("changing a comment", () => {
  const change: (
    data: JSONObject,
    props?: DatabaseCommonInteractionProps,
  ) => Promise<UpdateBy<IncidentPostmortemComment>> = async (
    data: JSONObject,
    props: DatabaseCommonInteractionProps = propsOf(MAYA),
  ): Promise<UpdateBy<IncidentPostmortemComment>> => {
    const updateBy: UpdateBy<IncidentPostmortemComment> = {
      query: { _id: THREAD_ID },
      data: data as never,
      props: props,
      limit: 1,
      skip: 0,
    };

    await hooks.onBeforeUpdate(updateBy);
    await hooks.onUpdatePermitted(updateBy);
    return updateBy;
  };

  beforeEach(() => {
    heldRows = [
      comment({
        _id: THREAD_ID.toString(),
        createdByUserId: new ObjectID(MAYA),
        mentionedUserIds: [ANA],
        notifiedUserIds: [ANA],
      }),
    ];
  });

  test("anything but its words, its mentions or whether it is resolved: no row is read", async () => {
    const updateBy: UpdateBy<IncidentPostmortemComment> = await change({
      quotedText: "x",
    });

    expect(heldReads).toBe(0);
    expect(updateBy.data).toEqual({ quotedText: "x" });
  });

  describe("its words", () => {
    test("by its writer: trimmed, and marked edited now", async () => {
      const data: JSONObject = { note: "  Not the root cause after all.  " };

      await change(data);

      expect(data["note"]).toBe("Not the root cause after all.");
      expect(data["editedAt"]).toEqual(NOW);
    });

    test("by anyone else - a project owner too - is refused: a comment's words are its writer's", async () => {
      for (const props of [
        propsOf(ANA),
        propsOf(ANA, [Permission.ProjectOwner]),
        propsOf(ANA, [Permission.ProjectAdmin]),
      ]) {
        const data: JSONObject = { note: "Put words in Maya's mouth." };

        await expect(change(data, props)).rejects.toThrow(
          NotAuthorizedException,
        );
        await expect(change(data, props)).rejects.toThrow(
          "Only the person who wrote this comment can change what it says. Reply to it instead.",
        );
        expect(data["editedAt"]).toBeUndefined();
      }
    });

    test("the writer is recognised whatever the case of their id", async () => {
      heldRows[0]!.createdByUserId = new ObjectID(MAYA.toUpperCase());

      await expect(change({ note: "Mine." })).resolves.toBeDefined();
    });

    test("by OneUptime itself is allowed", async () => {
      const data: JSONObject = { note: "Redacted by OneUptime." };

      await change(data, { isRoot: true, tenantId: PROJECT_ID });

      expect(data["note"]).toBe("Redacted by OneUptime.");
    });

    test("of several comments at once is refused: each is its writer's", async () => {
      heldRows.push(
        comment({
          _id: REPLY_ID.toString(),
          createdByUserId: new ObjectID(MAYA),
        }),
      );

      await expect(change({ note: "Both of mine." })).rejects.toThrow(
        "Edit one comment at a time: what a comment says is its writer's.",
      );
    });

    test("emptied is refused", async () => {
      await expect(change({ note: "  " })).rejects.toThrow(
        "A comment needs some words.",
      );
    });
  });

  describe("whom it mentions", () => {
    test("by anyone but its writer is refused", async () => {
      await expect(
        change({ mentionedUserIds: [LEO] }, propsOf(ANA)),
      ).rejects.toThrow(NotAuthorizedException);
    });

    test("someone mentioned who was not told yet is told next", async () => {
      const data: JSONObject = { mentionedUserIds: [ANA, LEO] };

      await change(data);

      expect(data["mentionedUserIds"]).toEqual([ANA, LEO]);
      expect(data["isMentionNotificationPending"]).toBe(true);
    });

    test("only people told already: nobody is told again", async () => {
      const data: JSONObject = { mentionedUserIds: [ANA.toUpperCase()] };

      await change(data);

      expect(data["mentionedUserIds"]).toEqual([ANA]);
      expect(data["isMentionNotificationPending"]).toBe(false);
    });

    test("members of the project only, never the writer: someone else's mention of the writer is left out too", async () => {
      const data: JSONObject = { mentionedUserIds: [MAYA, OUTSIDER] };

      await change(data);

      expect(data["mentionedUserIds"]).toEqual([]);
      expect(data["isMentionNotificationPending"]).toBe(false);
    });

    test("edited by OneUptime, the writer is still not mentioned", async () => {
      const data: JSONObject = { mentionedUserIds: [MAYA, LEO] };

      await change(data, { isRoot: true, tenantId: PROJECT_ID });

      expect(data["mentionedUserIds"]).toEqual([LEO]);
      expect(data["isMentionNotificationPending"]).toBe(true);
    });

    test("too many people are refused", async () => {
      const people: Array<string> = [];

      for (let index: number = 0; index < 26; index++) {
        people.push(
          `bbbbbbbb-bbbb-4bbb-8bbb-${String(index).padStart(12, "0")}`,
        );
      }

      await expect(change({ mentionedUserIds: people })).rejects.toThrow(
        "A comment mentions at most 25 people.",
      );
    });
  });

  describe("whether it is resolved", () => {
    test("resolved: who resolved it and when, written by OneUptime", async () => {
      const data: JSONObject = {
        isResolved: true,
        resolvedByUser: { _id: LEO },
      };

      // Anyone who may change comments resolves a thread, not only its writer.
      await change(data, propsOf(ANA));

      expect(data["isResolved"]).toBe(true);
      expect(data["resolvedAt"]).toEqual(NOW);
      expect(data["resolvedByUserId"]).toEqual(new ObjectID(ANA));
      expect(data["resolvedByUser"]).toBeUndefined();
    });

    test("reopened: who resolved it and when are cleared", async () => {
      const data: JSONObject = {
        isResolved: false,
        resolvedAt: new Date("2026-01-01T00:00:00.000Z"),
        resolvedByUserId: new ObjectID(LEO),
        resolvedByUser: { _id: LEO },
      };

      await change(data, propsOf(ANA));

      expect(data["isResolved"]).toBe(false);
      expect(data["resolvedAt"]).toBeNull();
      expect(data["resolvedByUserId"]).toBeNull();
      expect(data["resolvedByUser"]).toBeUndefined();
    });

    test("anything but true reopens it", async () => {
      for (const value of ["true", 1, null]) {
        const data: JSONObject = { isResolved: value };

        await change(data);

        expect(data["isResolved"]).toBe(false);
        expect(data["resolvedAt"]).toBeNull();
      }
    });

    test("resolved by OneUptime, with nobody signed in: resolved by nobody in particular", async () => {
      const data: JSONObject = { isResolved: true };

      await change(data, { isRoot: true, tenantId: PROJECT_ID });

      expect(data["resolvedAt"]).toEqual(NOW);
      expect(data["resolvedByUserId"]).toBeNull();
    });

    test("a reply is not resolved on its own: its thread is", async () => {
      heldRows = [
        comment({
          _id: REPLY_ID.toString(),
          threadId: THREAD_ID,
          createdByUserId: new ObjectID(MAYA),
        }),
      ];

      for (const isResolved of [true, false]) {
        await expect(change({ isResolved: isResolved })).rejects.toThrow(
          "A reply is not resolved on its own. Resolve the thread from its first comment.",
        );
      }
    });

    test("nor among several comments resolved at once", async () => {
      heldRows.push(comment({ _id: REPLY_ID.toString(), threadId: THREAD_ID }));

      await expect(change({ isResolved: true })).rejects.toThrow(
        "A reply is not resolved on its own.",
      );
    });
  });

  test("of a private incident: the update reaches only the comments its people may read", async () => {
    const asMaya: UpdateBy<IncidentPostmortemComment> = await change({
      isResolved: true,
    });
    const asOneUptime: UpdateBy<IncidentPostmortemComment> = await change(
      { isResolved: true },
      { isRoot: true, tenantId: PROJECT_ID },
    );

    expect(
      (asMaya.query as Record<string, unknown>)["incidentId"],
    ).toBeDefined();
    expect(
      (asOneUptime.query as Record<string, unknown>)["incidentId"],
    ).toBeUndefined();
  });

  test("server-owned bookkeeping columns are stamped in onUpdatePermitted so column permission checks accept member updates", async () => {
    const memberProps: DatabaseCommonInteractionProps = propsOf(MAYA, [
      Permission.ProjectMember,
    ]);
    const allowedColumns: Array<string> =
      ColumnPermissions.getModelColumnsByPermissions(
        IncidentPostmortemComment,
        ColumnPermissions.getColumnCheckRows(memberProps),
        DatabaseRequestType.Update,
      ).columns;

    for (const payload of [
      { note: "  Updated note  " },
      { mentionedUserIds: [ANA, LEO] },
      { isResolved: true },
    ] as Array<JSONObject>) {
      const updateBy: UpdateBy<IncidentPostmortemComment> = {
        query: { _id: THREAD_ID },
        data: { ...payload } as never,
        props: memberProps,
        limit: 1,
        skip: 0,
      };

      await hooks.onBeforeUpdate(updateBy);

      const dataAfterBefore: Record<string, unknown> =
        updateBy.data as unknown as Record<string, unknown>;

      // Nothing left in updateBy.data after onBeforeUpdate is forbidden to the caller.
      for (const key of Object.keys(dataAfterBefore)) {
        expect(allowedColumns).toContain(key);
      }

      await hooks.onUpdatePermitted(updateBy);

      if (payload["note"] !== undefined) {
        expect(dataAfterBefore["editedAt"]).toEqual(NOW);
      }
      if (payload["mentionedUserIds"] !== undefined) {
        expect(dataAfterBefore["isMentionNotificationPending"]).toBe(true);
      }
      if (payload["isResolved"] !== undefined) {
        expect(dataAfterBefore["resolvedAt"]).toEqual(NOW);
        expect(dataAfterBefore["resolvedByUserId"]).toEqual(new ObjectID(MAYA));
      }
    }
  });
});

describe("deleting a comment", () => {
  const remove: (
    props: DatabaseCommonInteractionProps,
  ) => Promise<DeleteBy<IncidentPostmortemComment>> = async (
    props: DatabaseCommonInteractionProps,
  ): Promise<DeleteBy<IncidentPostmortemComment>> => {
    const deleteBy: DeleteBy<IncidentPostmortemComment> = {
      query: { _id: THREAD_ID },
      props: props,
      limit: 1,
      skip: 0,
    } as DeleteBy<IncidentPostmortemComment>;

    await hooks.onBeforeDelete(deleteBy);
    return deleteBy;
  };

  beforeEach(() => {
    heldRows = [
      comment({
        _id: THREAD_ID.toString(),
        createdByUserId: new ObjectID(MAYA),
      }),
    ];
  });

  test("its writer deletes it", async () => {
    await expect(remove(propsOf(MAYA))).resolves.toBeDefined();
    expect(heldReads).toBe(1);
  });

  test("anyone else is refused, and told to resolve the thread instead", async () => {
    await expect(remove(propsOf(ANA))).rejects.toThrow(NotAuthorizedException);
    await expect(remove(propsOf(ANA))).rejects.toThrow(
      "Only the person who wrote this comment, or a Project Owner or Project Admin, can delete it. Resolve the thread instead.",
    );
  });

  test("a project owner or admin deletes anyone's, without the rows being read", async () => {
    for (const permission of [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
    ]) {
      await expect(remove(propsOf(ANA, [permission]))).resolves.toBeDefined();
    }

    expect(heldReads).toBe(0);
  });

  test("a blocked project admin is not treated as a moderator", async () => {
    const blockedAdminProps: DatabaseCommonInteractionProps = {
      userId: new ObjectID(ANA),
      tenantId: PROJECT_ID,
      userTenantAccessPermission: {
        [PROJECT_ID.toString()]: {
          _type: "UserTenantAccessPermission",
          projectId: PROJECT_ID,
          permissions: [
            permissionRow(Permission.ProjectAdmin),
            {
              _type: "UserPermission",
              permission: Permission.ProjectAdmin,
              labelIds: [],
              isBlockPermission: true,
            },
          ],
          isBlockPermission: false,
        },
      },
    } as unknown as DatabaseCommonInteractionProps;

    await expect(remove(blockedAdminProps)).rejects.toThrow(
      NotAuthorizedException,
    );
  });

  test("OneUptime deletes anyone's", async () => {
    await expect(
      remove({ isRoot: true, tenantId: PROJECT_ID }),
    ).resolves.toBeDefined();
    await expect(
      remove({ isMasterAdmin: true, userId: new ObjectID(LEO) }),
    ).resolves.toBeDefined();
  });

  test("a project member who may delete comments still deletes only their own", async () => {
    await expect(
      remove(
        propsOf(ANA, [
          Permission.ProjectMember,
          Permission.DeleteIncidentPostmortemComment,
        ]),
      ),
    ).rejects.toThrow(NotAuthorizedException);
  });

  test("several at once, one of them someone else's: refused", async () => {
    heldRows.push(
      comment({
        _id: REPLY_ID.toString(),
        createdByUserId: new ObjectID(ANA),
      }),
    );

    await expect(remove(propsOf(MAYA))).rejects.toThrow(NotAuthorizedException);
  });

  test("a comment whose writer is gone is not anyone's to delete but a moderator's", async () => {
    heldRows = [comment({ _id: THREAD_ID.toString() })];

    await expect(remove(propsOf(MAYA))).rejects.toThrow(NotAuthorizedException);
    await expect(
      remove(propsOf(LEO, [Permission.ProjectAdmin])),
    ).resolves.toBeDefined();
  });

  test("the delete reaches only the comments of incidents its person may read", async () => {
    const deleteBy: DeleteBy<IncidentPostmortemComment> = await remove(
      propsOf(MAYA),
    );

    expect(
      (deleteBy.query as Record<string, unknown>)["incidentId"],
    ).toBeDefined();
  });
});

describe("reading comments", () => {
  test("as a person: only the comments of incidents they may read", async () => {
    const findBy: FindBy<IncidentPostmortemComment> = {
      query: { incidentId: INCIDENT_ID },
      props: propsOf(MAYA),
      limit: 10,
      skip: 0,
    } as FindBy<IncidentPostmortemComment>;

    await hooks.onBeforeFind(findBy);

    // The incident's privacy joins the incident asked for.
    expect((findBy.query as Record<string, unknown>)["incidentId"]).not.toEqual(
      INCIDENT_ID,
    );
  });

  test("as OneUptime: as asked", async () => {
    const findBy: FindBy<IncidentPostmortemComment> = {
      query: { incidentId: INCIDENT_ID },
      props: { isRoot: true },
      limit: 10,
      skip: 0,
    } as FindBy<IncidentPostmortemComment>;

    await hooks.onBeforeFind(findBy);

    expect(findBy.query).toEqual({ incidentId: INCIDENT_ID });
  });

  test("a comment's read is narrowed by its incident", () => {
    expect(
      IncidentPostmortemCommentService.getColumnsReadHooksNarrowBy(),
    ).toEqual(["incidentId"]);
  });
});
