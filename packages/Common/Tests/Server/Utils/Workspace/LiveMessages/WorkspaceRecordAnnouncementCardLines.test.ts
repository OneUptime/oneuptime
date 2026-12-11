import WorkspaceLiveMessage from "../../../../../Models/DatabaseModels/WorkspaceLiveMessage";
import DatabaseConfig from "../../../../../Server/DatabaseConfig";
import PostgresAppInstance from "../../../../../Server/Infrastructure/PostgresDatabase";
import WorkspaceLiveMessageService from "../../../../../Server/Services/WorkspaceLiveMessageService";
import WorkspaceLiveMessages, {
  WorkspaceLiveMessageEdit,
} from "../../../../../Server/Utils/Workspace/LiveMessages/WorkspaceLiveMessages";
import WorkspaceRecordAnnouncementCard from "../../../../../Server/Utils/Workspace/LiveMessages/WorkspaceRecordAnnouncementCard";
import MicrosoftTeamsUtil from "../../../../../Server/Utils/Workspace/MicrosoftTeams/MicrosoftTeams";
import SlackActionType from "../../../../../Server/Utils/Workspace/Slack/Actions/ActionTypes";
import SlackUtil from "../../../../../Server/Utils/Workspace/Slack/Slack";
import WorkspaceCreatedCardLines, {
  WorkspaceCreatedCard,
} from "../../../../../Server/Utils/Workspace/WorkspaceCreatedCardLines";
import Hostname from "../../../../../Types/API/Hostname";
import Protocol from "../../../../../Types/API/Protocol";
import { JSONObject } from "../../../../../Types/JSON";
import ObjectID from "../../../../../Types/ObjectID";
import WorkspaceLiveMessageKey, {
  WorkspaceLiveMessageAnnouncementRecordType,
  WorkspaceLiveMessageCardState,
  WorkspaceLiveMessageData,
  WorkspaceLiveMessageDestinationType,
} from "../../../../../Types/Workspace/WorkspaceLiveMessageKey";
import {
  WorkspaceMessageBlock,
  WorkspacePayloadButtons,
  WorkspacePayloadContext,
  WorkspacePayloadMarkdown,
} from "../../../../../Types/Workspace/WorkspaceMessagePayload";
import WorkspaceType from "../../../../../Types/Workspace/WorkspaceType";
import { mdText } from "../../../../../Utils/Markdown/FeedMarkdown";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

jest.mock("../../../../../Server/Utils/Logger");

/*
 * A RECORD'S CREATED CARD SAYS WHO IS ON IT, AND STAYS CURRENT (#13787).
 *
 * The lines - roles, owners, linked alerts - sit between the card's state
 * and its buttons, are read again whenever the card is drawn, and the card
 * is drawn again when one of them changes: in the state it showed last,
 * which each post keeps (cardState), so its buttons stay as they were.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "13787000-0000-4000-8000-000000000001",
);

const LEAD: WorkspacePayloadMarkdown = {
  _type: "WorkspacePayloadMarkdown",
  text: "🚨 **[Incident INC-49](https://oneuptime.test/i/49) Created**: Checkout is down",
};

const COMMANDER_LINE: string = "👤 Incident Commander: **Nitin Bharathy**";
const OWNERS_LINE: string = "👥 Owners: **Overseers** (team)";

const CARD: WorkspaceCreatedCard = {
  lines: [
    mdText`👤 Incident Commander: **${"Nitin Bharathy"}**`,
    mdText`👥 Owners: **${"Overseers"}** (team)`,
  ],
  facts: ["Role:r:u", "OwnerTeam:t"],
};

let recordId: ObjectID;
let card: WorkspaceCreatedCard;
let kept: Array<WorkspaceLiveMessage>;
let readCard: SpyInstance<typeof WorkspaceCreatedCardLines.read>;
let updateKept: SpyInstance<typeof WorkspaceLiveMessages.updateKept>;
let findKept: SpyInstance<typeof WorkspaceLiveMessageService.findByMessageKey>;

function keptCard(
  workspaceType: WorkspaceType,
  messageData: WorkspaceLiveMessageData,
): WorkspaceLiveMessage {
  const row: WorkspaceLiveMessage = new WorkspaceLiveMessage();
  row.id = ObjectID.generate();
  row.projectId = PROJECT_ID;
  row.workspaceType = workspaceType;
  row.messageKey = WorkspaceLiveMessageKey.forRecordAnnouncement(
    WorkspaceLiveMessageAnnouncementRecordType.Incident,
    recordId,
  );
  row.destinationType = WorkspaceLiveMessageDestinationType.Channel;
  row.channelId = `${workspaceType}-channel`;
  row.messageId = "1700000000.000100";
  row.contentHash = "old-hash";
  row.messageData = { leadBlocks: [LEAD], ...messageData };
  return row;
}

// What a drawn card says, block by block: a text, or the kind of block.
function said(blocks: Array<WorkspaceMessageBlock>): Array<string> {
  return blocks.map((block: WorkspaceMessageBlock): string => {
    if (block._type === "WorkspacePayloadContext") {
      return (block as WorkspacePayloadContext).text;
    }

    if (block._type === "WorkspacePayloadMarkdown") {
      return "lead";
    }

    if (block._type === "WorkspacePayloadButtons") {
      return `buttons: ${(block as WorkspacePayloadButtons).buttons
        .map((button: { actionId?: string | undefined }): string => {
          return button.actionId || "";
        })
        .join(", ")}`;
    }

    return block._type;
  });
}

function drawn(call: number = 0): {
  blocks: Array<WorkspaceMessageBlock>;
  messageData: WorkspaceLiveMessageData | undefined;
} {
  const args: Parameters<typeof WorkspaceLiveMessages.updateKept>[0] =
    updateKept.mock.calls[call]![0];

  return { blocks: args.messageBlocks, messageData: args.messageData };
}

beforeEach(() => {
  recordId = ObjectID.generate();
  card = CARD;
  kept = [];

  jest
    .spyOn(DatabaseConfig, "getHost")
    .mockResolvedValue(new Hostname("oneuptime.test"));
  jest
    .spyOn(DatabaseConfig, "getHttpProtocol")
    .mockResolvedValue(Protocol.HTTPS);
  jest
    .spyOn(WorkspaceLiveMessages, "withLock")
    .mockImplementation(
      async <T>(_key: string, work: () => Promise<T>): Promise<T> => {
        return await work();
      },
    );

  findKept = jest
    .spyOn(WorkspaceLiveMessageService, "findByMessageKey")
    .mockImplementation((async () => {
      return kept;
    }) as never);

  readCard = jest
    .spyOn(WorkspaceCreatedCardLines, "read")
    .mockImplementation((async () => {
      return card;
    }) as never);

  updateKept = jest
    .spyOn(WorkspaceLiveMessages, "updateKept")
    .mockResolvedValue(WorkspaceLiveMessageEdit.Updated);
});

afterEach(() => {
  jest.restoreAllMocks();
});

// Lets the redraws started in the background run to their end.
async function settle(): Promise<void> {
  for (let turn: number = 0; turn < 20; turn++) {
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 0);
    });
  }
}

async function acknowledge(): Promise<void> {
  await WorkspaceRecordAnnouncementCard.refresh({
    projectId: PROJECT_ID,
    recordType: WorkspaceLiveMessageAnnouncementRecordType.Incident,
    recordId: recordId,
    stateName: "Acknowledged",
    stateEmoji: "👀",
    isAcknowledged: true,
    isResolved: false,
  });
}

async function redraw(): Promise<void> {
  await WorkspaceRecordAnnouncementCard.redraw({
    projectId: PROJECT_ID,
    recordType: WorkspaceLiveMessageAnnouncementRecordType.Incident,
    recordId: recordId,
  });
}

describe("a Created card's state changes", () => {
  test("its lines say who is on the record, between its state and its buttons", async () => {
    kept = [keptCard(WorkspaceType.Slack, { createdCardFacts: [] })];

    await acknowledge();

    expect(said(drawn().blocks)).toEqual([
      "lead",
      "WorkspacePayloadDivider",
      "👀 Current State: **Acknowledged**",
      COMMANDER_LINE,
      OWNERS_LINE,
      `buttons: ${SlackActionType.ResolveIncident}, ${SlackActionType.ViewAddIncidentNote}, ${SlackActionType.ViewIncident}`,
    ]);
  });

  test("the state it is drawn in is kept with it, beside what it kept already", async () => {
    kept = [
      keptCard(WorkspaceType.Slack, {
        createdCardFacts: ["OwnerTeam:t"],
        parentMessageId: "1699999999.000001",
      }),
    ];

    await acknowledge();

    expect(drawn().messageData).toEqual({
      leadBlocks: [LEAD],
      createdCardFacts: ["OwnerTeam:t"],
      parentMessageId: "1699999999.000001",
      cardState: {
        stateName: "Acknowledged",
        stateEmoji: "👀",
        isAcknowledged: true,
        isResolved: false,
      },
    });
  });

  test("a card posted before cards said who is on a record says it from its next state on", async () => {
    kept = [keptCard(WorkspaceType.Slack, {})];

    await acknowledge();

    expect(said(drawn().blocks)).toContain(OWNERS_LINE);
  });

  test("who is on the record is read once for every post of the card", async () => {
    kept = [
      keptCard(WorkspaceType.Slack, { createdCardFacts: [] }),
      keptCard(WorkspaceType.MicrosoftTeams, { createdCardFacts: [] }),
      keptCard(WorkspaceType.Mattermost, { createdCardFacts: [] }),
      keptCard(WorkspaceType.Matrix, { createdCardFacts: [] }),
    ];

    await acknowledge();

    expect(readCard).toHaveBeenCalledTimes(1);
    expect(updateKept).toHaveBeenCalledTimes(4);

    for (let call: number = 0; call < 4; call++) {
      expect(said(drawn(call).blocks)).toContain(COMMANDER_LINE);
    }
  });

  test("Slack shows the lines as small text, Microsoft Teams as a card's text", async () => {
    kept = [
      keptCard(WorkspaceType.Slack, { createdCardFacts: [] }),
      keptCard(WorkspaceType.MicrosoftTeams, { createdCardFacts: [] }),
    ];

    await acknowledge();

    const slack: string = JSON.stringify(
      SlackUtil.getBlocksFromWorkspaceMessagePayload({
        messageBlocks: drawn(0).blocks,
      }),
    );

    // Slack's own Markdown: bold with one asterisk, kept apart from the words around it.
    expect(slack).toContain("Incident Commander: \u200b*Nitin Bharathy*\u200b");
    expect(slack).toContain('"type":"context"');

    const teams: JSONObject =
      MicrosoftTeamsUtil.buildAdaptiveCardFromMessageBlocks({
        messageBlocks: drawn(1).blocks,
      });

    expect(JSON.stringify(teams["body"])).toContain(
      "Incident Commander: **Nitin Bharathy**",
    );
  });

  test("nobody on the record: the card as it always was", async () => {
    card = { lines: [], facts: [] };
    kept = [keptCard(WorkspaceType.Slack, { createdCardFacts: [] })];

    await acknowledge();

    expect(said(drawn().blocks)).toEqual([
      "lead",
      "WorkspacePayloadDivider",
      "👀 Current State: **Acknowledged**",
      `buttons: ${SlackActionType.ResolveIncident}, ${SlackActionType.ViewAddIncidentNote}, ${SlackActionType.ViewIncident}`,
    ]);
  });

  test("no post of the card kept: nothing is read", async () => {
    kept = [];

    await acknowledge();

    expect(readCard).not.toHaveBeenCalled();
    expect(updateKept).not.toHaveBeenCalled();
  });
});

describe("who is on a record changes", () => {
  test("each post of the card is drawn again in the state it showed last: an acknowledged incident keeps Resolve, not Acknowledge", async () => {
    kept = [
      keptCard(WorkspaceType.Slack, {
        createdCardFacts: [],
        cardState: {
          stateName: "Acknowledged",
          stateEmoji: "👀",
          isAcknowledged: true,
          isResolved: false,
        },
      }),
    ];

    await redraw();

    expect(said(drawn().blocks)).toEqual([
      "lead",
      "WorkspacePayloadDivider",
      "👀 Current State: **Acknowledged**",
      COMMANDER_LINE,
      OWNERS_LINE,
      `buttons: ${SlackActionType.ResolveIncident}, ${SlackActionType.ViewAddIncidentNote}, ${SlackActionType.ViewIncident}`,
    ]);
  });

  test("a card whose state never changed is drawn as it was posted: no state line, Acknowledge and Resolve", async () => {
    kept = [keptCard(WorkspaceType.Slack, { createdCardFacts: [] })];

    await redraw();

    expect(said(drawn().blocks)).toEqual([
      "lead",
      "WorkspacePayloadDivider",
      COMMANDER_LINE,
      OWNERS_LINE,
      `buttons: ${SlackActionType.AcknowledgeIncident}, ${SlackActionType.ResolveIncident}, ${SlackActionType.ViewAddIncidentNote}, ${SlackActionType.ViewIncident}`,
    ]);
    expect(drawn().messageData?.cardState).toEqual({});
  });

  test("posts in different states are each drawn in their own", async () => {
    kept = [
      keptCard(WorkspaceType.Slack, {
        createdCardFacts: [],
        cardState: {
          stateName: "Resolved",
          stateEmoji: "✅",
          isResolved: true,
          isAcknowledged: true,
        },
      }),
      keptCard(WorkspaceType.MicrosoftTeams, { createdCardFacts: [] }),
    ];

    await redraw();

    expect(said(drawn(0).blocks)).toContain("✅ Current State: **Resolved**");
    expect(said(drawn(0).blocks).join("\n")).not.toContain(
      SlackActionType.ResolveIncident,
    );
    expect(said(drawn(1).blocks).join("\n")).toContain(
      SlackActionType.AcknowledgeIncident,
    );
    expect(readCard).toHaveBeenCalledTimes(1);
  });

  test("a card posted before cards said who is on a record is left as it is", async () => {
    kept = [keptCard(WorkspaceType.Slack, {})];

    await redraw();

    expect(readCard).not.toHaveBeenCalled();
    expect(updateKept).not.toHaveBeenCalled();
  });

  test("a kept post with no Created message to draw - a thread's first post - is left as it is", async () => {
    const threadRoot: WorkspaceLiveMessage = keptCard(WorkspaceType.Slack, {
      createdCardFacts: [],
    });
    threadRoot.messageData = { createdCardFacts: [] };
    kept = [threadRoot];

    await redraw();

    expect(updateKept).not.toHaveBeenCalled();
  });

  test("what the card showed first stays kept: a redraw never changes the facts held messages are checked against", async () => {
    kept = [
      keptCard(WorkspaceType.Slack, {
        createdCardFacts: ["OwnerTeam:t"],
      }),
    ];

    await redraw();

    expect(drawn().messageData?.createdCardFacts).toEqual(["OwnerTeam:t"]);
  });

  test("a state kept as anything but its own fields is read as the fields it has", () => {
    expect(
      WorkspaceRecordAnnouncementCard.getCardState({
        stateName: "Acknowledged",
        isAcknowledged: "yes",
        isResolved: false,
        extra: "x",
      } as unknown as WorkspaceLiveMessageCardState),
    ).toEqual({ stateName: "Acknowledged", isResolved: false });
    expect(WorkspaceRecordAnnouncementCard.getCardState(undefined)).toEqual({});
    expect(WorkspaceRecordAnnouncementCard.getCardState(null)).toEqual({});
  });

  test("never throws: kept posts that cannot be read, or a card that cannot be edited", async () => {
    findKept.mockRejectedValue(new Error("database is down"));

    await expect(redraw()).resolves.toBeUndefined();

    findKept.mockResolvedValue([
      keptCard(WorkspaceType.Slack, { createdCardFacts: [] }),
    ]);
    updateKept.mockRejectedValue(new Error("Slack is down"));

    await expect(redraw()).resolves.toBeUndefined();
  });
});

describe("drawn again in the background", () => {
  const record: () => {
    projectId: ObjectID;
    recordType: WorkspaceLiveMessageAnnouncementRecordType;
    recordId: ObjectID;
  } = () => {
    return {
      projectId: PROJECT_ID,
      recordType: WorkspaceLiveMessageAnnouncementRecordType.Incident,
      recordId: recordId,
    };
  };

  test("with no database, nothing", () => {
    jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(false);
    const redrawSpy: SpyInstance<
      typeof WorkspaceRecordAnnouncementCard.redraw
    > = jest.spyOn(WorkspaceRecordAnnouncementCard, "redraw");

    WorkspaceRecordAnnouncementCard.redrawInBackground(record());

    expect(redrawSpy).not.toHaveBeenCalled();
    expect(WorkspaceRecordAnnouncementCard.isRedrawWaiting(record())).toBe(
      false,
    );
  });

  test("an owner rule adding five teams at once draws the card once: the changes that come while one redraw waits are drawn by it", async () => {
    jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);

    let letItRead: () => void = (): void => {};
    const lockHeld: Promise<void> = new Promise<void>((resolve: () => void) => {
      letItRead = resolve;
    });

    // The record's lock is held elsewhere until let go.
    jest
      .spyOn(WorkspaceLiveMessages, "withLock")
      .mockImplementation(
        async <T>(_key: string, work: () => Promise<T>): Promise<T> => {
          await lockHeld;
          return await work();
        },
      );

    kept = [keptCard(WorkspaceType.Slack, { createdCardFacts: [] })];

    for (let team: number = 0; team < 5; team++) {
      WorkspaceRecordAnnouncementCard.redrawInBackground(record());
    }

    expect(WorkspaceRecordAnnouncementCard.isRedrawWaiting(record())).toBe(
      true,
    );

    letItRead();
    await settle();

    expect(findKept).toHaveBeenCalledTimes(1);
    expect(updateKept).toHaveBeenCalledTimes(1);
    expect(WorkspaceRecordAnnouncementCard.isRedrawWaiting(record())).toBe(
      false,
    );
  });

  test("a change that comes once the waiting redraw has read the record draws the card again", async () => {
    jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);

    kept = [keptCard(WorkspaceType.Slack, { createdCardFacts: [] })];

    let secondAsked: boolean = false;

    // The record is read; then another owner is added before it is drawn.
    findKept.mockImplementation((async () => {
      if (!secondAsked) {
        secondAsked = true;
        WorkspaceRecordAnnouncementCard.redrawInBackground(record());
      }

      return kept;
    }) as never);

    WorkspaceRecordAnnouncementCard.redrawInBackground(record());
    await settle();

    expect(findKept).toHaveBeenCalledTimes(2);
    expect(updateKept).toHaveBeenCalledTimes(2);
  });

  test("a redraw that fails lets the next one through", async () => {
    jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
    jest
      .spyOn(WorkspaceLiveMessages, "withLock")
      .mockRejectedValueOnce(new Error("lock is down"));

    WorkspaceRecordAnnouncementCard.redrawInBackground(record());
    await settle();

    expect(WorkspaceRecordAnnouncementCard.isRedrawWaiting(record())).toBe(
      false,
    );
  });
});
