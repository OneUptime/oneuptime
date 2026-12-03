import PostmortemMentionNotifications, {
  getMentionExcerpt,
  MENTION_EXCERPT_MAX_LENGTH,
  PostmortemMentionFacts,
  PostmortemMentionPlace,
} from "../../../../Server/Utils/Incident/PostmortemMentionNotifications";
import AccessTokenService from "../../../../Server/Services/AccessTokenService";
import IncidentPostmortemCommentService from "../../../../Server/Services/IncidentPostmortemCommentService";
import IncidentService from "../../../../Server/Services/IncidentService";
import ProjectService from "../../../../Server/Services/ProjectService";
import TeamMemberService from "../../../../Server/Services/TeamMemberService";
import UserNotificationSettingService from "../../../../Server/Services/UserNotificationSettingService";
import PassesSeen, { idsAsSeen } from "../../TestingUtils/PassesSeen";
import UserService from "../../../../Server/Services/UserService";
import FindOneBy from "../../../../Server/Types/Database/FindOneBy";
import logger from "../../../../Server/Utils/Logger";
import Incident from "../../../../Models/DatabaseModels/Incident";
import IncidentPostmortemComment from "../../../../Models/DatabaseModels/IncidentPostmortemComment";
import Project from "../../../../Models/DatabaseModels/Project";
import User from "../../../../Models/DatabaseModels/User";
import URL from "../../../../Types/API/URL";
import DatabaseCommonInteractionProps from "../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import Email from "../../../../Types/Email";
import EmailTemplateType from "../../../../Types/Email/EmailTemplateType";
import Name from "../../../../Types/Name";
import NotificationSettingEventType from "../../../../Types/NotificationSetting/NotificationSettingEventType";
import ObjectID from "../../../../Types/ObjectID";
import { buildNotificationSms } from "../../../../Utils/Sms/NotificationSms";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

/*
 * TELLING PEOPLE THEY WERE MENTIONED IN A POSTMORTEM (#12074).
 *
 * Who: the people mentioned, each once - members of the project who can
 * read the incident, never the person who wrote the mention. What: their
 * SEND_POSTMORTEM_MENTION_NOTIFICATION setting's channels, seeded for a
 * member who has none yet, naming who mentioned them in which incident,
 * with the words around it and a link to the postmortem. When: a comment's
 * mentions by the Workers - only the people the comment had not told yet.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "10000000-0000-4000-8000-000000000001",
);
const INCIDENT_ID: ObjectID = new ObjectID(
  "20000000-0000-4000-8000-000000000001",
);
const OTHER_INCIDENT_ID: ObjectID = new ObjectID(
  "20000000-0000-4000-8000-000000000002",
);
const PRIYA: ObjectID = new ObjectID("90000000-0000-4000-8000-000000000001");
const ALEX: ObjectID = new ObjectID("90000000-0000-4000-8000-000000000002");
const SAM: ObjectID = new ObjectID("90000000-0000-4000-8000-000000000003");
const OUTSIDER: ObjectID = new ObjectID("90000000-0000-4000-8000-000000000009");

const POSTMORTEM_URL: string = `https://oneuptime.example.com/dashboard/${PROJECT_ID.toString()}/incidents/${INCIDENT_ID.toString()}/postmortem`;

const NAMES: Record<string, string> = {
  [PRIYA.toString()]: "Priya Raman",
  [ALEX.toString()]: "Alex Kim",
  [SAM.toString()]: "Sam Lee",
};

// The state the mocks read.
let projectMembers: Set<string>;
let readers: Set<string>;
let failingPermissionLookups: Set<string>;
let failingSends: Set<string>;
let incident: Incident | null;
let project: Project | null;
let commentsToTell: Array<IncidentPostmortemComment>;
let sent: Array<{
  userId: string;
  projectId: string;
  eventType: NotificationSettingEventType;
  subject: string;
  message: string;
  sms: string;
  push: { title: string; body: string; url?: string | undefined };
}>;
let seeded: Array<string>;

const id: (value: ObjectID) => string = (value: ObjectID): string => {
  return value.toString();
};

const idsOf: (values: Array<ObjectID>) => Array<string> = (
  values: Array<ObjectID>,
): Array<string> => {
  return values.map(id);
};

const sentTo: () => Array<string> = (): Array<string> => {
  return sent.map((entry: { userId: string }): string => {
    return entry.userId;
  });
};

const incidentNamed: (data: {
  title?: string | undefined;
  incidentNumber?: number | undefined;
  incidentNumberWithPrefix?: string | undefined;
}) => Incident = (data: {
  title?: string | undefined;
  incidentNumber?: number | undefined;
  incidentNumberWithPrefix?: string | undefined;
}): Incident => {
  const model: Incident = new Incident();
  model._id = INCIDENT_ID.toString();
  model.projectId = PROJECT_ID;

  if (data.title !== undefined) {
    model.title = data.title;
  }

  if (data.incidentNumber !== undefined) {
    model.incidentNumber = data.incidentNumber;
  }

  if (data.incidentNumberWithPrefix !== undefined) {
    model.incidentNumberWithPrefix = data.incidentNumberWithPrefix;
  }

  return model;
};

// A comment to tell, with what it leaves out (`without`) left out.
const postmortemComment: (
  overrides: Partial<IncidentPostmortemComment>,
  without?: Array<"projectId" | "incidentId" | "createdByUserId">,
) => IncidentPostmortemComment = (
  overrides: Partial<IncidentPostmortemComment>,
  without: Array<"projectId" | "incidentId" | "createdByUserId"> = [],
): IncidentPostmortemComment => {
  const model: IncidentPostmortemComment = new IncidentPostmortemComment();
  model._id = ObjectID.generate().toString();
  model.projectId = PROJECT_ID;
  model.incidentId = INCIDENT_ID;
  model.createdByUserId = PRIYA;
  model.note = "Is this the real root cause, @Alex Kim?";
  model.mentionedUserIds = [];
  model.notifiedUserIds = [];
  Object.assign(model, overrides);

  for (const key of without) {
    delete model[key];
  }

  return model;
};

beforeEach(() => {
  projectMembers = new Set<string>([id(PRIYA), id(ALEX), id(SAM)]);
  readers = new Set<string>([id(PRIYA), id(ALEX), id(SAM)]);
  failingPermissionLookups = new Set<string>();
  failingSends = new Set<string>();
  incident = incidentNamed({
    title: "Checkout is down",
    incidentNumber: 42,
    incidentNumberWithPrefix: "INC-42",
  });
  project = new Project();
  project.name = "Storefront";
  commentsToTell = [];
  sent = [];
  seeded = [];

  for (const level of ["debug", "info", "warn", "error"] as const) {
    jest.spyOn(logger, level).mockImplementation((() => {
      return undefined;
    }) as never);
  }

  jest
    .spyOn(TeamMemberService, "filterUsersToProjectMembers")
    .mockImplementation((async (data: { users: Array<User> }) => {
      return data.users.filter((candidate: User): boolean => {
        return projectMembers.has(candidate.id!.toString());
      });
    }) as never);

  jest
    .spyOn(
      AccessTokenService,
      "getDatabaseCommonInteractionPropsByUserAndProject",
    )
    .mockImplementation((async (data: {
      userId: ObjectID;
      projectId: ObjectID;
    }) => {
      if (failingPermissionLookups.has(data.userId.toString())) {
        throw new Error("Their permissions could not be read.");
      }

      return { userId: data.userId, tenantId: data.projectId };
    }) as never);

  // The incident, read as each person to ask whether they may.
  jest.spyOn(IncidentService, "findOneBy").mockImplementation((async (
    findOneBy: FindOneBy<Incident>,
  ) => {
    const props: DatabaseCommonInteractionProps = findOneBy.props;

    if (!readers.has(props.userId?.toString() || "")) {
      return null;
    }

    return incident;
  }) as never);

  // The incident, read as OneUptime for what the message says.
  jest.spyOn(IncidentService, "findOneById").mockImplementation((async () => {
    return incident;
  }) as never);

  jest
    .spyOn(IncidentService, "getIncidentLinkInDashboard")
    .mockImplementation((async (projectId: ObjectID, incidentId: ObjectID) => {
      return URL.fromString(
        `https://oneuptime.example.com/dashboard/${projectId.toString()}/incidents/${incidentId.toString()}`,
      );
    }) as never);

  jest.spyOn(ProjectService, "findOneById").mockImplementation((async () => {
    return project;
  }) as never);

  jest.spyOn(UserService, "findOneById").mockImplementation((async (data: {
    id: ObjectID;
  }) => {
    const name: string | undefined = NAMES[data.id.toString()];

    if (!name) {
      return null;
    }

    const user: User = new User();
    user._id = data.id.toString();
    user.name = new Name(name);
    user.email = new Email(`${data.id.toString().slice(-4)}@example.com`);
    return user;
  }) as never);

  jest
    .spyOn(UserNotificationSettingService, "ensureSettingExistsForUser")
    .mockImplementation((async (data: { userId: ObjectID }) => {
      seeded.push(data.userId.toString());
    }) as never);

  jest
    .spyOn(UserNotificationSettingService, "sendUserNotification")
    .mockImplementation((async (
      data: Parameters<
        typeof UserNotificationSettingService.sendUserNotification
      >[0],
    ) => {
      if (failingSends.has(data.userId.toString())) {
        throw new Error("Their notification settings are broken.");
      }

      sent.push({
        userId: data.userId.toString(),
        projectId: data.projectId.toString(),
        eventType: data.eventType,
        subject: data.emailEnvelope.subject || "",
        message: String(data.emailEnvelope.vars?.["message"] || ""),
        sms: data.smsMessage.message,
        push: {
          title: data.pushNotificationMessage.title,
          body: data.pushNotificationMessage.body,
          url: data.pushNotificationMessage.clickAction,
        },
      });
    }) as never);

  jest
    .spyOn(IncidentPostmortemCommentService, "takeCommentsWithMentionsToTell")
    .mockImplementation((async () => {
      return commentsToTell;
    }) as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("the words a message quotes", () => {
  test("nothing, when there are none", () => {
    expect(getMentionExcerpt(null)).toBe("");
    expect(getMentionExcerpt(undefined)).toBe("");
    expect(getMentionExcerpt("")).toBe("");
    expect(getMentionExcerpt("  \n \n  ")).toBe("");
  });

  test("on one line, each line trimmed, blank lines left out", () => {
    expect(
      getMentionExcerpt(
        "  Is this the real root cause?  \n\n\n  @Alex Kim, the disk graph says otherwise.\n",
      ),
    ).toBe(
      "Is this the real root cause? @Alex Kim, the disk graph says otherwise.",
    );
  });

  test("up to 280 characters as they are", () => {
    expect(MENTION_EXCERPT_MAX_LENGTH).toBe(280);
    expect(getMentionExcerpt("x".repeat(280))).toBe("x".repeat(280));
  });

  test("longer ones cut to 280, the cut marked", () => {
    const excerpt: string = getMentionExcerpt("x".repeat(1000));

    expect(excerpt).toBe(`${"x".repeat(279)}…`);
    expect(excerpt).toHaveLength(280);
  });

  test("a cut that falls after a space does not end in it", () => {
    expect(getMentionExcerpt(`${"a".repeat(278)}  ${"b".repeat(50)}`)).toBe(
      `${"a".repeat(278)}…`,
    );
  });
});

describe("who is told", () => {
  const recipients: (
    userIds: Array<ObjectID | string>,
    mentionedByUserId?: ObjectID | null,
  ) => Promise<Array<string>> = async (
    userIds: Array<ObjectID | string>,
    mentionedByUserId: ObjectID | null = PRIYA,
  ): Promise<Array<string>> => {
    return idsOf(
      await PostmortemMentionNotifications.getRecipients({
        projectId: PROJECT_ID,
        incidentId: INCIDENT_ID,
        userIds: userIds,
        mentionedByUserId: mentionedByUserId,
      }),
    );
  };

  test("the people mentioned who are members and can read the incident", async () => {
    await expect(recipients([ALEX, SAM])).resolves.toEqual([id(ALEX), id(SAM)]);
  });

  test("never the person who wrote the mention, whatever the case of their id", async () => {
    await expect(
      recipients([PRIYA.toString().toUpperCase(), ALEX]),
    ).resolves.toEqual([id(ALEX)]);
    await expect(
      recipients([PRIYA, ALEX], new ObjectID(PRIYA.toString().toUpperCase())),
    ).resolves.toEqual([id(ALEX)]);
  });

  test("each person once, however often they are mentioned", async () => {
    await expect(
      recipients([ALEX, ALEX.toString().toUpperCase(), ` ${ALEX.toString()} `]),
    ).resolves.toEqual([id(ALEX)]);
  });

  test("ids that are no ids are left out", async () => {
    await expect(recipients(["not-an-id", "", ALEX])).resolves.toEqual([
      id(ALEX),
    ]);
  });

  test("someone outside the project is not told, and nobody is asked about when nobody is left", async () => {
    await expect(recipients([OUTSIDER, ALEX])).resolves.toEqual([id(ALEX)]);

    (
      TeamMemberService.filterUsersToProjectMembers as unknown as jest.Mock
    ).mockClear();

    await expect(recipients([PRIYA, "not-an-id"])).resolves.toEqual([]);
    expect(
      TeamMemberService.filterUsersToProjectMembers,
    ).not.toHaveBeenCalled();
  });

  test("a member who may not read the incident - a private one, a block - is not told", async () => {
    readers = new Set<string>([id(SAM)]);

    await expect(recipients([ALEX, SAM])).resolves.toEqual([id(SAM)]);

    // Each asked as themselves, with their own permissions in the project.
    expect(
      AccessTokenService.getDatabaseCommonInteractionPropsByUserAndProject,
    ).toHaveBeenCalledWith({ userId: ALEX, projectId: PROJECT_ID });
  });

  test("a check that fails is a no", async () => {
    failingPermissionLookups.add(id(ALEX));

    await expect(recipients([ALEX, SAM])).resolves.toEqual([id(SAM)]);
  });

  test("whether a person can read the incident is asked of that incident, in that project", async () => {
    await PostmortemMentionNotifications.canReadIncident({
      userId: ALEX,
      projectId: PROJECT_ID,
      incidentId: OTHER_INCIDENT_ID,
    });

    const asked: FindOneBy<Incident> = (
      IncidentService.findOneBy as unknown as jest.Mock
    ).mock.calls[0]![0] as FindOneBy<Incident>;

    expect(asked.query).toEqual({
      _id: OTHER_INCIDENT_ID.toString(),
      projectId: PROJECT_ID,
    });
    expect(asked.props).toEqual({ userId: ALEX, tenantId: PROJECT_ID });
  });
});

describe("what they are told", () => {
  const facts: (
    overrides?: Partial<PostmortemMentionFacts>,
  ) => PostmortemMentionFacts = (
    overrides: Partial<PostmortemMentionFacts> = {},
  ): PostmortemMentionFacts => {
    return {
      projectId: PROJECT_ID,
      incidentId: INCIDENT_ID,
      incidentLabel: "Incident INC-42",
      incidentTitle: "Checkout is down",
      projectName: "Storefront",
      mentionedBy: "Priya Raman",
      place: PostmortemMentionPlace.Comment,
      excerpt: "Is this the real root cause, @Alex Kim?",
      url: POSTMORTEM_URL,
      ...overrides,
    };
  };

  test("by email: who mentioned them, where, in which incident and project, the words, and the link", () => {
    const messages: ReturnType<
      typeof PostmortemMentionNotifications.buildMessages
    > = PostmortemMentionNotifications.buildMessages(facts());

    expect(messages.emailEnvelope.templateType).toBe(
      EmailTemplateType.SimpleMessage,
    );
    expect(messages.emailEnvelope.isSubjectLiteral).toBe(true);
    expect(messages.emailEnvelope.subject).toBe(
      "Priya Raman mentioned you in the postmortem of Incident INC-42 (Checkout is down)",
    );
    expect(messages.emailEnvelope.vars).toEqual({
      subject:
        "Priya Raman mentioned you in the postmortem of Incident INC-42 (Checkout is down)",
      message: `Priya Raman mentioned you in a comment on the postmortem of Incident INC-42 (Checkout is down), in the project Storefront: "Is this the real root cause, @Alex Kim?" You can open the postmortem here: ${POSTMORTEM_URL}`,
    });
  });

  test("a mention in the postmortem itself says so", () => {
    const messages: ReturnType<
      typeof PostmortemMentionNotifications.buildMessages
    > = PostmortemMentionNotifications.buildMessages(
      facts({ place: PostmortemMentionPlace.Postmortem }),
    );

    expect(messages.emailEnvelope.vars?.["message"]).toContain(
      "Priya Raman mentioned you in the postmortem of Incident INC-42 (Checkout is down), in the project Storefront:",
    );
  });

  test("with no words to quote, the sentence ends", () => {
    const messages: ReturnType<
      typeof PostmortemMentionNotifications.buildMessages
    > = PostmortemMentionNotifications.buildMessages(facts({ excerpt: "" }));

    expect(messages.emailEnvelope.vars?.["message"]).toBe(
      `Priya Raman mentioned you in a comment on the postmortem of Incident INC-42 (Checkout is down), in the project Storefront. You can open the postmortem here: ${POSTMORTEM_URL}`,
    );
    expect(messages.pushNotificationMessage.body).toBe(
      "In the postmortem of Incident INC-42 (Checkout is down). Click to open it.",
    );
  });

  test("an incident with no title is named by its number alone", () => {
    const messages: ReturnType<
      typeof PostmortemMentionNotifications.buildMessages
    > = PostmortemMentionNotifications.buildMessages(
      facts({ incidentTitle: "" }),
    );

    expect(messages.emailEnvelope.subject).toBe(
      "Priya Raman mentioned you in the postmortem of Incident INC-42",
    );
  });

  test("by SMS, call and push, as the other notifications are", () => {
    const messages: ReturnType<
      typeof PostmortemMentionNotifications.buildMessages
    > = PostmortemMentionNotifications.buildMessages(facts());

    expect(messages.smsMessage.message).toBe(
      buildNotificationSms(
        "Priya Raman mentioned you in the postmortem of Incident INC-42 (Checkout is down).",
      ),
    );
    expect(messages.callRequestMessage.data).toEqual([
      {
        sayMessage:
          "This is a message from OneUptime. Priya Raman mentioned you in the postmortem of Incident INC-42, in the project Storefront. To unsubscribe from this notification go to User Settings in OneUptime Dashboard. Good bye.",
      },
    ]);
    expect(messages.pushNotificationMessage.title).toBe(
      "Priya Raman mentioned you",
    );
    expect(messages.pushNotificationMessage.body).toBe(
      "Incident INC-42 (Checkout is down): Is this the real root cause, @Alex Kim?",
    );
    expect(messages.pushNotificationMessage.clickAction).toBe(POSTMORTEM_URL);
    expect(messages.pushNotificationMessage.tag).toBe(
      `postmortem-mention-${INCIDENT_ID.toString()}`,
    );
  });

  describe("the facts a message is made of", () => {
    const read: (
      mentionedByUserId?: ObjectID | null,
    ) => Promise<PostmortemMentionFacts | null> = async (
      mentionedByUserId: ObjectID | null = PRIYA,
    ): Promise<PostmortemMentionFacts | null> => {
      return await PostmortemMentionNotifications.getFacts({
        projectId: PROJECT_ID,
        incidentId: INCIDENT_ID,
        mentionedByUserId: mentionedByUserId,
        place: PostmortemMentionPlace.Comment,
        text: "Is this the real root cause,\n\n@Alex Kim?",
      });
    };

    test("the incident by its number and title, the project, the author, the words and the postmortem's link", async () => {
      await expect(read()).resolves.toEqual({
        projectId: PROJECT_ID,
        incidentId: INCIDENT_ID,
        incidentLabel: "Incident INC-42",
        incidentTitle: "Checkout is down",
        projectName: "Storefront",
        mentionedBy: "Priya Raman",
        place: PostmortemMentionPlace.Comment,
        excerpt: "Is this the real root cause, @Alex Kim?",
        url: POSTMORTEM_URL,
      });
    });

    test("an incident without a prefixed number is named by its number, one without either as an incident", async () => {
      incident = incidentNamed({
        title: "Checkout is down",
        incidentNumber: 7,
      });
      expect((await read())!.incidentLabel).toBe("Incident #7");

      incident = incidentNamed({ title: "Checkout is down" });
      expect((await read())!.incidentLabel).toBe("An incident");
    });

    test("an author with no name is named by their email, one gone or none as someone", async () => {
      jest.spyOn(UserService, "findOneById").mockImplementation((async () => {
        const user: User = new User();
        user.email = new Email("priya@example.com");
        return user;
      }) as never);
      expect((await read())!.mentionedBy).toBe("priya@example.com");

      jest.spyOn(UserService, "findOneById").mockImplementation((async () => {
        return null;
      }) as never);
      expect((await read())!.mentionedBy).toBe("Someone");

      expect((await read(null))!.mentionedBy).toBe("Someone");
    });

    test("a project that cannot be read is named OneUptime", async () => {
      project = null;

      expect((await read())!.projectName).toBe("OneUptime");
    });

    test("an incident that is gone gives no facts", async () => {
      incident = null;

      await expect(read()).resolves.toBeNull();
    });
  });
});

describe("telling them", () => {
  const notify: (
    userIds: Array<ObjectID | string>,
    place?: PostmortemMentionPlace,
  ) => Promise<Array<string>> = async (
    userIds: Array<ObjectID | string>,
    place: PostmortemMentionPlace = PostmortemMentionPlace.Postmortem,
  ): Promise<Array<string>> => {
    return idsOf(
      await PostmortemMentionNotifications.notify({
        projectId: PROJECT_ID,
        incidentId: INCIDENT_ID,
        userIds: userIds,
        mentionedByUserId: PRIYA,
        place: place,
        text: "Root cause: @Alex Kim found the full disk.",
      }),
    );
  };

  test("each person through their own postmortem mention setting, seeded first", async () => {
    await expect(notify([ALEX, SAM])).resolves.toEqual([id(ALEX), id(SAM)]);

    expect(sentTo()).toEqual([id(ALEX), id(SAM)]);
    expect(seeded).toEqual([id(ALEX), id(SAM)]);

    for (const entry of sent) {
      expect(entry.eventType).toBe(
        NotificationSettingEventType.SEND_POSTMORTEM_MENTION_NOTIFICATION,
      );
      expect(entry.projectId).toBe(PROJECT_ID.toString());
      expect(entry.subject).toBe(
        "Priya Raman mentioned you in the postmortem of Incident INC-42 (Checkout is down)",
      );
      expect(entry.message).toContain(
        '"Root cause: @Alex Kim found the full disk."',
      );
      expect(entry.push.url).toBe(POSTMORTEM_URL);
    }
  });

  test("the people mentioned are seeded and told in one pass that names them all, what their notifications read of them read once for all (#12603)", async () => {
    const seen: PassesSeen = new PassesSeen();
    jest
      .spyOn(UserNotificationSettingService, "ensureSettingExistsForUser")
      .mockImplementation((async (data: {
        userId: ObjectID;
      }): Promise<void> => {
        await seen.see("seed", data.userId);
      }) as never);
    jest
      .spyOn(UserNotificationSettingService, "sendUserNotification")
      .mockImplementation((async (data: {
        userId: ObjectID;
      }): Promise<void> => {
        await seen.see("send", data.userId);
      }) as never);

    await notify([ALEX, SAM]);

    expect(seen.people("seed")).toEqual(idsAsSeen([ALEX, SAM]));
    expect(seen.people("send")).toEqual(idsAsSeen([ALEX, SAM]));
    expect(seen.isOnePassNamingEveryone()).toBe(true);
    expect(seen.namedBy(1)).toEqual(idsAsSeen([ALEX, SAM]));
  });

  test("one person's broken setting does not stop the others being told", async () => {
    failingSends.add(id(ALEX));

    await expect(notify([ALEX, SAM])).resolves.toEqual([id(SAM)]);
    expect(sentTo()).toEqual([id(SAM)]);
  });

  test("nobody to tell: nothing is read for a message, nothing sent", async () => {
    await expect(notify([PRIYA, OUTSIDER])).resolves.toEqual([]);

    expect(IncidentService.findOneById).not.toHaveBeenCalled();
    expect(sent).toEqual([]);
  });

  test("an incident that is gone tells nobody", async () => {
    incident = null;

    await expect(notify([ALEX])).resolves.toEqual([]);
    expect(sent).toEqual([]);
  });
});

describe("the Workers telling a comment's mentions", () => {
  test("tell only the people each comment had not told before, as its writer, quoting it", async () => {
    commentsToTell = [
      postmortemComment({
        note: "Is this the real root cause, @Alex Kim and @Sam Lee?",
        mentionedUserIds: [id(ALEX), id(SAM)],
        // Alex was told when the comment was posted; Sam was added since.
        notifiedUserIds: [id(ALEX).toUpperCase()],
      }),
    ];

    await expect(
      PostmortemMentionNotifications.sendPendingCommentMentions(50),
    ).resolves.toBe(1);

    expect(sentTo()).toEqual([id(SAM)]);
    expect(sent[0]!.message).toContain(
      'Priya Raman mentioned you in a comment on the postmortem of Incident INC-42 (Checkout is down), in the project Storefront: "Is this the real root cause, @Alex Kim and @Sam Lee?"',
    );
    expect(
      IncidentPostmortemCommentService.takeCommentsWithMentionsToTell,
    ).toHaveBeenCalledWith({ limit: 50 });
  });

  test("a comment whose people were all told, or that names no incident, tells nobody - and still counts as taken", async () => {
    commentsToTell = [
      postmortemComment({
        mentionedUserIds: [id(ALEX)],
        notifiedUserIds: [id(ALEX)],
      }),
      postmortemComment({ mentionedUserIds: [], notifiedUserIds: [] }),
      postmortemComment({ mentionedUserIds: [id(SAM)] }, ["incidentId"]),
      postmortemComment({ mentionedUserIds: [id(SAM)] }, ["projectId"]),
    ];

    await expect(
      PostmortemMentionNotifications.sendPendingCommentMentions(50),
    ).resolves.toBe(4);
    expect(sent).toEqual([]);
  });

  test("a comment that cannot be told does not stop the next", async () => {
    const notify: SpyInstance<typeof PostmortemMentionNotifications.notify> =
      jest.spyOn(PostmortemMentionNotifications, "notify");

    notify.mockRejectedValueOnce(new Error("The database went away.") as never);

    commentsToTell = [
      postmortemComment({ mentionedUserIds: [id(ALEX)] }),
      postmortemComment({
        incidentId: INCIDENT_ID,
        mentionedUserIds: [id(SAM)],
      }),
    ];

    await expect(
      PostmortemMentionNotifications.sendPendingCommentMentions(10),
    ).resolves.toBe(2);

    expect(notify).toHaveBeenCalledTimes(2);
    expect(notify.mock.calls[1]![0]).toEqual({
      projectId: PROJECT_ID,
      incidentId: INCIDENT_ID,
      userIds: [id(SAM)],
      mentionedByUserId: PRIYA,
      place: PostmortemMentionPlace.Comment,
      text: "Is this the real root cause, @Alex Kim?",
    });
    expect(sentTo()).toEqual([id(SAM)]);
  });

  test("a comment written by nobody in particular is told as written by someone", async () => {
    commentsToTell = [
      postmortemComment({ mentionedUserIds: [id(ALEX)] }, ["createdByUserId"]),
    ];

    await PostmortemMentionNotifications.sendPendingCommentMentions(10);

    expect(sent[0]!.subject).toBe(
      "Someone mentioned you in the postmortem of Incident INC-42 (Checkout is down)",
    );
  });

  test("nothing to tell: nothing taken", async () => {
    await expect(
      PostmortemMentionNotifications.sendPendingCommentMentions(10),
    ).resolves.toBe(0);
    expect(sent).toEqual([]);
  });
});
