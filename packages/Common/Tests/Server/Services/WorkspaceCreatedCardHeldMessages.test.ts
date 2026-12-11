import WorkspaceLiveMessage from "../../../Models/DatabaseModels/WorkspaceLiveMessage";
import WorkspaceNotificationRule from "../../../Models/DatabaseModels/WorkspaceNotificationRule";
import WorkspaceLiveMessageService from "../../../Server/Services/WorkspaceLiveMessageService";
import WorkspaceNotificationLogService from "../../../Server/Services/WorkspaceNotificationLogService";
import WorkspaceNotificationRuleService, {
  WorkspaceMarkdownNotification,
} from "../../../Server/Services/WorkspaceNotificationRuleService";
import WorkspaceRecordAnnouncementCard from "../../../Server/Utils/Workspace/LiveMessages/WorkspaceRecordAnnouncementCard";
import WorkspaceUtil from "../../../Server/Utils/Workspace/Workspace";
import { WorkspaceSendMessageResponse } from "../../../Server/Utils/Workspace/WorkspaceBase";
import WorkspaceCreatedCardFacts from "../../../Server/Utils/Workspace/WorkspaceCreatedCardFacts";
import WorkspaceCreatedMessageFirst from "../../../Server/Utils/Workspace/WorkspaceCreatedMessageFirst";
import WorkspaceMarkdownNotificationJSON from "../../../Server/Utils/Workspace/WorkspaceMarkdownNotificationJSON";
import FilterCondition from "../../../Types/Filter/FilterCondition";
import ObjectID from "../../../Types/ObjectID";
import BaseNotificationRule from "../../../Types/Workspace/NotificationRules/BaseNotificationRule";
import NotificationRuleEventType from "../../../Types/Workspace/NotificationRules/EventType";
import { NotificationRuleUpdateKind } from "../../../Types/Workspace/NotificationRules/NotificationRuleUpdates";
import NotificationRuleWorkspaceChannel from "../../../Types/Workspace/NotificationRules/NotificationRuleWorkspaceChannel";
import WorkspaceLiveMessageKey, {
  WorkspaceLiveMessageAnnouncementRecordType,
  WorkspaceLiveMessageDestinationType,
} from "../../../Types/Workspace/WorkspaceLiveMessageKey";
import WorkspaceMessagePayload from "../../../Types/Workspace/WorkspaceMessagePayload";
import WorkspaceType from "../../../Types/Workspace/WorkspaceType";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

jest.mock("../../../Server/Utils/Logger");

/*
 * A CHANNEL HEARS OF HOW A RECORD STARTED FROM ITS CREATED CARD ONLY
 * (#13787).
 *
 * Declaring INC-49 from ALT-69, in a project with an owner rule and a
 * primary incident role, posted "Incident Created" and then, in the same
 * second, "declared from 1 alert", "added team Overseers to the Incident
 * INC-49 as the owner" and "took the Incident Commander role". The card
 * says all of that now. Each of those messages was held back until the
 * card was out (WorkspaceCreatedMessageFirst); in its turn it is left out
 * of each channel whose card shows what it says, and posted everywhere
 * else.
 *
 * Here the whole way from sendWorkspaceMarkdownNotification to the payloads
 * handed to Slack and Microsoft Teams is the real code; only the incident's
 * channels, the project's rules, the kept cards and the send itself are
 * stand-ins.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "13787000-0000-4000-8000-000000000001",
);

const OVERSEERS: ObjectID = new ObjectID(
  "13787000-0000-4000-8000-0000000000b1",
);
const COMMANDER_ROLE: ObjectID = new ObjectID(
  "13787000-0000-4000-8000-0000000000d1",
);
const DECLARER: ObjectID = new ObjectID("13787000-0000-4000-8000-0000000000c1");

const OWNER_TEAM: string = WorkspaceCreatedCardFacts.ownerTeam(OVERSEERS);
const COMMANDER: string = WorkspaceCreatedCardFacts.role({
  roleId: COMMANDER_ROLE,
  userId: DECLARER,
});

// The incident's own channels, one in each workspace.
const OWN_CHANNELS: Partial<
  Record<WorkspaceType, Array<NotificationRuleWorkspaceChannel>>
> = {
  [WorkspaceType.Slack]: [
    {
      id: "C0INC49",
      name: "inc-49",
      workspaceType: WorkspaceType.Slack,
    } as NotificationRuleWorkspaceChannel,
  ],
  [WorkspaceType.MicrosoftTeams]: [
    {
      id: "19:inc-49@thread.tacv2",
      name: "inc-49",
      workspaceType: WorkspaceType.MicrosoftTeams,
      teamId: "team-1",
    } as NotificationRuleWorkspaceChannel,
  ],
};

function rule(
  workspaceType: WorkspaceType,
  notificationRule: Partial<BaseNotificationRule>,
): WorkspaceNotificationRule {
  const workspaceRule: WorkspaceNotificationRule =
    new WorkspaceNotificationRule();
  workspaceRule.id = ObjectID.generate();
  workspaceRule.projectId = PROJECT_ID;
  workspaceRule.workspaceType = workspaceType;
  workspaceRule.eventType = NotificationRuleEventType.Incident;
  workspaceRule.name = "Every incident";
  workspaceRule.notificationRule = {
    _type: "IncidentNotificationRule",
    filterCondition: FilterCondition.All,
    filters: [],
    shouldPostToExistingChannel: false,
    existingChannelNames: "",
    ...notificationRule,
  } as BaseNotificationRule;
  return workspaceRule;
}

// Rules that post every incident to #incidents, and in Microsoft Teams to a chat too.
const RULES: Partial<Record<WorkspaceType, Array<WorkspaceNotificationRule>>> =
  {
    [WorkspaceType.Slack]: [
      rule(WorkspaceType.Slack, {
        shouldPostToExistingChannel: true,
        existingChannelNames: "incidents",
      }),
    ],
    [WorkspaceType.MicrosoftTeams]: [
      rule(WorkspaceType.MicrosoftTeams, {
        shouldPostToExistingChannel: true,
        existingChannelNames: "incidents",
        shouldPostToExistingChat: true,
        existingChatIds: ["chat-ops"],
      } as Partial<BaseNotificationRule>),
    ],
  };

// Where each card was posted: workspace, channel or chat, and what it showed.
interface KeptCard {
  workspaceType: WorkspaceType;
  channelId: string;
  facts: Array<string> | undefined;
  isChat?: boolean;
}

let incidentId: ObjectID;
let posted: Array<WorkspaceMessagePayload>;
let keptCards: Array<KeptCard>;
let findCards: SpyInstance<typeof WorkspaceLiveMessageService.findByMessageKey>;
let redraws: SpyInstance<
  typeof WorkspaceRecordAnnouncementCard.redrawInBackground
>;

function keptRows(): Array<WorkspaceLiveMessage> {
  return keptCards.map((card: KeptCard): WorkspaceLiveMessage => {
    const row: WorkspaceLiveMessage = new WorkspaceLiveMessage();
    row.id = ObjectID.generate();
    row.projectId = PROJECT_ID;
    row.workspaceType = card.workspaceType;
    row.messageKey = WorkspaceLiveMessageKey.forRecordAnnouncement(
      WorkspaceLiveMessageAnnouncementRecordType.Incident,
      incidentId,
    );
    row.destinationType = card.isChat
      ? WorkspaceLiveMessageDestinationType.Chat
      : WorkspaceLiveMessageDestinationType.Channel;
    row.channelId = card.channelId;
    row.messageId = "1700000000.000100";
    row.messageData = {
      leadBlocks: [],
      ...(card.facts ? { createdCardFacts: card.facts } : {}),
    };
    return row;
  });
}

// The card, posted everywhere the incident's messages go, showing `facts`.
function cardPostedEverywhere(facts: Array<string> | undefined): void {
  keptCards = [
    { workspaceType: WorkspaceType.Slack, channelId: "C0INC49", facts },
    // #incidents, which the rule names by name, as Slack resolved it.
    { workspaceType: WorkspaceType.Slack, channelId: "C0INCIDENTS", facts },
    {
      workspaceType: WorkspaceType.MicrosoftTeams,
      channelId: "19:inc-49@thread.tacv2",
      facts,
    },
    {
      workspaceType: WorkspaceType.MicrosoftTeams,
      channelId: "19:incidents@thread.tacv2",
      facts,
    },
    {
      workspaceType: WorkspaceType.MicrosoftTeams,
      channelId: "chat-ops",
      facts,
      isChat: true,
    },
  ];
}

beforeEach(() => {
  incidentId = ObjectID.generate();
  posted = [];
  keptCards = [];

  jest
    .spyOn(WorkspaceNotificationRuleService, "hasConnectedWorkspace")
    .mockResolvedValue(true);

  jest
    .spyOn(
      WorkspaceNotificationRuleService,
      "createChannelsForRulesThatNowMatch",
    )
    .mockResolvedValue([] as never);

  jest
    .spyOn(WorkspaceUtil, "getMessageBlocksByMarkdown")
    .mockImplementation((async (data: { markdown: string }) => {
      return [WorkspaceType.Slack, WorkspaceType.MicrosoftTeams].map(
        (workspaceType: WorkspaceType) => {
          return {
            workspaceType: workspaceType,
            messageBlocks: [
              { _type: "WorkspacePayloadMarkdown", text: data.markdown },
            ],
          };
        },
      );
    }) as never);

  jest
    .spyOn(
      // Private: jest.spyOn names public methods, so through a view typed as it is.
      WorkspaceNotificationRuleService as unknown as {
        getWorkspaceChannelsByNotificationFor: (typeof WorkspaceNotificationRuleService)["getWorkspaceChannelsByNotificationFor"];
      },
      "getWorkspaceChannelsByNotificationFor",
    )
    .mockImplementation(
      async (data: {
        workspaceType: WorkspaceType;
      }): Promise<Array<NotificationRuleWorkspaceChannel>> => {
        return OWN_CHANNELS[data.workspaceType] || [];
      },
    );

  jest
    .spyOn(WorkspaceNotificationRuleService, "getMatchingNotificationRules")
    .mockImplementation((async (data: { workspaceType: WorkspaceType }) => {
      return RULES[data.workspaceType] || [];
    }) as never);

  jest
    .spyOn(WorkspaceUtil, "postMessageToAllWorkspaceChannelsAsBot")
    .mockImplementation((async (data: {
      messagePayloadsByWorkspace: Array<WorkspaceMessagePayload>;
    }): Promise<Array<WorkspaceSendMessageResponse>> => {
      posted.push(...data.messagePayloadsByWorkspace);
      return [];
    }) as never);

  jest
    .spyOn(WorkspaceNotificationLogService, "create")
    .mockResolvedValue(undefined as never);

  findCards = jest
    .spyOn(WorkspaceLiveMessageService, "findByMessageKey")
    .mockImplementation((async () => {
      return keptRows();
    }) as never);

  redraws = jest
    .spyOn(WorkspaceRecordAnnouncementCard, "redrawInBackground")
    .mockImplementation((): void => {});
});

afterEach(async () => {
  await WorkspaceCreatedMessageFirst.postHeld({ incidentId: incidentId });
  jest.restoreAllMocks();
});

function ownerMessage(
  facts: Array<string> | undefined,
  markdown: string = "👨🏻‍👩🏻‍👦🏻 Added team **Overseers** to the [Incident INC-49](https://oneuptime.test/i/49) as the owner.",
): WorkspaceMarkdownNotification {
  return {
    projectId: PROJECT_ID,
    notificationFor: { incidentId: incidentId },
    feedInfoInMarkdown: markdown,
    workspaceNotification: {
      sendWorkspaceNotification: true,
      updateKinds: [NotificationRuleUpdateKind.Owners],
      ...(facts ? { createdCardFacts: facts } : {}),
    },
  };
}

/*
 * Where each payload went:
 * "<workspace>:<channel ids>|<channel names>|<chats>|except <ids>".
 */
function whereSent(): Array<string> {
  return posted.map((payload: WorkspaceMessagePayload): string => {
    const except: Array<string> = payload.exceptChannelIds || [];

    return `${payload.workspaceType}:${payload.channelIds.join(",")}|${payload.channelNames.join(",")}|${(payload.chatIds || []).join(",")}${except.length > 0 ? `|except ${except.join(",")}` : ""}`;
  });
}

const EVERYWHERE: Array<string> = [
  "Slack:C0INC49||",
  "Slack:|incidents|",
  "MicrosoftTeams:19:inc-49@thread.tacv2||",
  "MicrosoftTeams:|incidents|",
  "MicrosoftTeams:||chat-ops",
];

// A message made while the incident is being created, posted in its turn.
async function heldThenPosted(
  message: WorkspaceMarkdownNotification,
): Promise<void> {
  await WorkspaceCreatedMessageFirst.hold({ incidentId: incidentId });
  await WorkspaceNotificationRuleService.sendWorkspaceMarkdownNotification(
    message,
  );

  // Held: nothing yet.
  expect(posted).toEqual([]);

  await WorkspaceCreatedMessageFirst.postHeld({ incidentId: incidentId });
}

describe("a message held for the incident's Created card (#13787)", () => {
  test("REGRESSION: 'Added team Overseers as the owner' is posted in no channel whose card says so", async () => {
    cardPostedEverywhere([OWNER_TEAM, COMMANDER]);

    await heldThenPosted(ownerMessage([OWNER_TEAM]));

    /*
     * The channels named by id are left out; #incidents, named by name, is
     * left out by the sender once it has found it.
     */
    expect(whereSent()).toEqual([
      "Slack:|incidents||except C0INC49,C0INCIDENTS",
      "MicrosoftTeams:|incidents||except 19:inc-49@thread.tacv2,19:incidents@thread.tacv2,chat-ops",
    ]);

    // Nothing the card lacks: it is not drawn again.
    expect(redraws).not.toHaveBeenCalled();
  });

  test("a channel the card was not posted in hears it, as it always did", async () => {
    cardPostedEverywhere([OWNER_TEAM]);
    // The card never reached the Microsoft Teams chat.
    keptCards = keptCards.filter((card: KeptCard): boolean => {
      return card.channelId !== "chat-ops";
    });

    await heldThenPosted(ownerMessage([OWNER_TEAM]));

    expect(whereSent()).toEqual([
      "Slack:|incidents||except C0INC49,C0INCIDENTS",
      "MicrosoftTeams:|incidents||except 19:inc-49@thread.tacv2,19:incidents@thread.tacv2",
      "MicrosoftTeams:||chat-ops|except 19:inc-49@thread.tacv2,19:incidents@thread.tacv2",
    ]);
  });

  test("the Incident Commander picked a moment after the card read the incident is posted everywhere, and the card drawn again to show it", async () => {
    // The card was read before the role was given: it shows the owners only.
    cardPostedEverywhere([OWNER_TEAM]);

    await heldThenPosted(
      ownerMessage(
        [COMMANDER],
        "👤 Took the Incident Commander role on Incident INC-49.",
      ),
    );

    expect(whereSent()).toEqual(EVERYWHERE);
    expect(redraws).toHaveBeenCalledTimes(1);
    expect(redraws).toHaveBeenCalledWith({
      projectId: PROJECT_ID,
      recordType: WorkspaceLiveMessageAnnouncementRecordType.Incident,
      recordId: incidentId,
    });
  });

  test("a message naming two facts is left out only where the card shows both", async () => {
    keptCards = [
      {
        workspaceType: WorkspaceType.Slack,
        channelId: "C0INC49",
        facts: [OWNER_TEAM, COMMANDER],
      },
      {
        workspaceType: WorkspaceType.Slack,
        channelId: "C0INCIDENTS",
        facts: [OWNER_TEAM],
      },
    ];

    await heldThenPosted(ownerMessage([OWNER_TEAM, COMMANDER]));

    expect(whereSent()).toEqual([
      "Slack:|incidents||except C0INC49",
      "MicrosoftTeams:19:inc-49@thread.tacv2||",
      "MicrosoftTeams:|incidents|",
      "MicrosoftTeams:||chat-ops",
    ]);
    expect(redraws).toHaveBeenCalledTimes(1);
  });

  test("a card posted before cards said who is on a record shows nothing: the message is posted everywhere", async () => {
    cardPostedEverywhere(undefined);

    await heldThenPosted(ownerMessage([OWNER_TEAM]));

    expect(whereSent()).toEqual(EVERYWHERE);
    expect(redraws).not.toHaveBeenCalled();
  });

  test("a held message that names no facts - a note - is posted everywhere, and no card is read for it", async () => {
    cardPostedEverywhere([OWNER_TEAM]);

    await heldThenPosted(ownerMessage(undefined, "📝 A note."));

    expect(whereSent()).toEqual(EVERYWHERE);
    expect(findCards).not.toHaveBeenCalled();
  });

  test("kept cards that cannot be read: posted everywhere", async () => {
    cardPostedEverywhere([OWNER_TEAM]);
    findCards.mockRejectedValue(new Error("database is down"));

    await heldThenPosted(ownerMessage([OWNER_TEAM]));

    expect(whereSent()).toEqual(EVERYWHERE);
  });

  test("a card posted nowhere - its post failed - leaves every channel to the message", async () => {
    keptCards = [];

    await heldThenPosted(ownerMessage([OWNER_TEAM]));

    expect(whereSent()).toEqual(EVERYWHERE);
    expect(redraws).not.toHaveBeenCalled();
  });

  test("taken over by another App server, stored as JSON, it still names its facts and is left out where the card says them", async () => {
    cardPostedEverywhere([OWNER_TEAM]);

    const stored: ReturnType<typeof WorkspaceMarkdownNotificationJSON.toJSON> =
      JSON.parse(
        JSON.stringify(
          WorkspaceMarkdownNotificationJSON.toJSON(ownerMessage([OWNER_TEAM])),
        ),
      );

    await WorkspaceNotificationRuleService.postStoredWorkspaceMarkdownNotification(
      stored,
    );

    expect(whereSent()).toEqual([
      "Slack:|incidents||except C0INC49,C0INCIDENTS",
      "MicrosoftTeams:|incidents||except 19:inc-49@thread.tacv2,19:incidents@thread.tacv2,chat-ops",
    ]);
  });
});

describe("what is never held back for the card", () => {
  test("a message made after the card was posted is news: posted everywhere, whatever the card says", async () => {
    cardPostedEverywhere([OWNER_TEAM]);

    await WorkspaceNotificationRuleService.sendWorkspaceMarkdownNotification(
      ownerMessage([OWNER_TEAM]),
    );

    expect(whereSent()).toEqual(EVERYWHERE);
    expect(findCards).not.toHaveBeenCalled();
  });

  test("the Created message itself goes out at once, wherever the incident's messages go", async () => {
    cardPostedEverywhere([OWNER_TEAM]);
    await WorkspaceCreatedMessageFirst.hold({ incidentId: incidentId });

    await WorkspaceNotificationRuleService.sendWorkspaceMarkdownNotification({
      ...ownerMessage([OWNER_TEAM], "🚨 Incident INC-49 Created:"),
      workspaceNotification: {
        sendWorkspaceNotification: true,
        announcesRecord: true,
        createdCardFacts: [OWNER_TEAM],
      },
    });

    expect(whereSent()).toEqual(EVERYWHERE);
    expect(findCards).not.toHaveBeenCalled();
  });
});

describe("leaving channels out of a destination", () => {
  const DESTINATION: WorkspaceMessagePayload = {
    _type: "WorkspaceMessagePayload",
    workspaceType: WorkspaceType.MicrosoftTeams,
    channelIds: ["19:a", "19:b"],
    channelNames: [],
    chatIds: ["chat-1", "chat-2"],
    messageBlocks: [],
    teamId: "team-1",
  };

  test("the channels and chats named by id are taken out, and the sender leaves out any found by name", () => {
    expect(
      WorkspaceNotificationRuleService.leaveOutChannels(DESTINATION, [
        "19:a",
        "chat-2",
      ]),
    ).toEqual({
      ...DESTINATION,
      channelIds: ["19:b"],
      chatIds: ["chat-1"],
      exceptChannelIds: ["19:a", "chat-2"],
    });
  });

  test("nothing left of it: none", () => {
    expect(
      WorkspaceNotificationRuleService.leaveOutChannels(DESTINATION, [
        "19:a",
        "19:b",
        "chat-1",
        "chat-2",
      ]),
    ).toBeNull();
  });

  test("a destination by name is kept for the sender to narrow, with what it left out already", () => {
    expect(
      WorkspaceNotificationRuleService.leaveOutChannels(
        {
          ...DESTINATION,
          channelIds: [],
          chatIds: undefined,
          channelNames: ["incidents"],
          exceptChannelIds: ["C0SAVED"],
        },
        ["C0INCIDENTS", "C0SAVED"],
      ),
    ).toEqual({
      ...DESTINATION,
      channelIds: [],
      chatIds: undefined,
      channelNames: ["incidents"],
      exceptChannelIds: ["C0SAVED", "C0INCIDENTS"],
    });
  });

  test("no channels to leave out: the destination as it is", () => {
    expect(
      WorkspaceNotificationRuleService.leaveOutChannels(DESTINATION, []),
    ).toBe(DESTINATION);
  });

  test("the destination given is never changed", () => {
    const given: WorkspaceMessagePayload = {
      ...DESTINATION,
      channelIds: [...DESTINATION.channelIds],
    };

    WorkspaceNotificationRuleService.leaveOutChannels(given, ["19:a"]);

    expect(given.channelIds).toEqual(["19:a", "19:b"]);
    expect(given.exceptChannelIds).toBeUndefined();
  });
});
