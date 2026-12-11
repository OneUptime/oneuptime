import WorkspaceLiveMessages from "../../../../../Server/Utils/Workspace/LiveMessages/WorkspaceLiveMessages";
import WorkspaceCreatedCardFacts from "../../../../../Server/Utils/Workspace/WorkspaceCreatedCardFacts";
import { WorkspaceSendMessageResponse } from "../../../../../Server/Utils/Workspace/WorkspaceBase";
import ObjectID from "../../../../../Types/ObjectID";
import WorkspaceLiveMessageKey, {
  WorkspaceLiveMessageAnnouncementRecordType,
} from "../../../../../Types/Workspace/WorkspaceLiveMessageKey";
import WorkspaceMessagePayload, {
  WorkspaceMessageBlock,
  WorkspacePayloadMarkdown,
} from "../../../../../Types/Workspace/WorkspaceMessagePayload";
import WorkspaceType from "../../../../../Types/Workspace/WorkspaceType";
import InMemoryLiveMessages from "./InMemoryLiveMessages";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

jest.mock("../../../../../Server/Utils/Logger");

/*
 * EACH POST OF A CREATED CARD KEEPS WHAT IT SHOWED (#13787).
 *
 * A message held for a record's Created card is left out of a channel only
 * when the card posted there shows everything it says. So each post of the
 * card keeps the facts its lines showed as it was posted - in a channel,
 * in a chat, and a card too long to edit too: it was posted, and says them.
 */

const PROJECT_ID: ObjectID = ObjectID.generate();
const INCIDENT_ID: ObjectID = ObjectID.generate();
const KEY: string = WorkspaceLiveMessageKey.forRecordAnnouncement(
  WorkspaceLiveMessageAnnouncementRecordType.Incident,
  INCIDENT_ID,
);

const OWNER_TEAM: string = WorkspaceCreatedCardFacts.ownerTeam(
  ObjectID.generate(),
);
const COMMANDER: string = WorkspaceCreatedCardFacts.role({
  roleId: ObjectID.generate(),
  userId: ObjectID.generate(),
});

function markdown(text: string): WorkspacePayloadMarkdown {
  return { _type: "WorkspacePayloadMarkdown", text: text };
}

function channelPayload(
  blocks: Array<WorkspaceMessageBlock>,
): WorkspaceMessagePayload {
  return {
    _type: "WorkspaceMessagePayload",
    workspaceType: WorkspaceType.Slack,
    messageBlocks: blocks,
    channelNames: [],
    channelIds: ["C0INC49"],
  };
}

const POSTED: Array<WorkspaceSendMessageResponse> = [
  {
    workspaceType: WorkspaceType.Slack,
    threads: [
      {
        channel: {
          id: "C0INC49",
          name: "inc-49",
          workspaceType: WorkspaceType.Slack,
        },
        threadId: "1700000000.000100",
      },
    ],
  },
];

let store: InMemoryLiveMessages;

beforeEach(() => {
  store = new InMemoryLiveMessages();
  store.install();
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("keepPosts, for a record's Created card", () => {
  const lead: Array<WorkspaceMessageBlock> = [markdown("🚨 Incident Created")];

  test("each post keeps the facts the card showed, beside its lead blocks", async () => {
    await WorkspaceLiveMessages.keepPosts({
      projectId: PROJECT_ID,
      messageKey: KEY,
      payloads: [channelPayload([...lead, markdown("buttons")])],
      responses: POSTED,
      leadBlocksByWorkspaceType: new Map([[WorkspaceType.Slack, lead]]),
      createdCardFacts: [OWNER_TEAM, COMMANDER],
    });

    expect(store.rows).toHaveLength(1);
    expect(store.rows[0]!.messageData).toEqual({
      leadBlocks: lead,
      createdCardFacts: [OWNER_TEAM, COMMANDER],
    });
  });

  test("a card that showed nobody keeps that too: no facts, and the post still counts as one that said who is on it", async () => {
    await WorkspaceLiveMessages.keepPosts({
      projectId: PROJECT_ID,
      messageKey: KEY,
      payloads: [channelPayload([...lead])],
      responses: POSTED,
      leadBlocksByWorkspaceType: new Map([[WorkspaceType.Slack, lead]]),
      createdCardFacts: [],
    });

    expect(store.rows[0]!.messageData?.createdCardFacts).toEqual([]);
  });

  test("a post made without them - before #13787, or of anything else - keeps none", async () => {
    await WorkspaceLiveMessages.keepPosts({
      projectId: PROJECT_ID,
      messageKey: KEY,
      payloads: [channelPayload([...lead])],
      responses: POSTED,
      leadBlocksByWorkspaceType: new Map([[WorkspaceType.Slack, lead]]),
    });

    expect(store.rows[0]!.messageData).toEqual({ leadBlocks: lead });
  });

  test("a card too long to edit keeps its facts all the same: it was posted, and says them", async () => {
    const blocks: Array<WorkspaceMessageBlock> = [];

    for (
      let index: number = 0;
      index <= WorkspaceLiveMessages.MAX_BLOCKS_IN_ONE_POST;
      index++
    ) {
      blocks.push(markdown(`line ${index}`));
    }

    await WorkspaceLiveMessages.keepPosts({
      projectId: PROJECT_ID,
      messageKey: KEY,
      payloads: [channelPayload(blocks)],
      responses: POSTED,
      leadBlocksByWorkspaceType: new Map([[WorkspaceType.Slack, lead]]),
      createdCardFacts: [OWNER_TEAM],
    });

    expect(store.rows).toHaveLength(1);
    // No lead blocks: it is never edited, so never drawn again.
    expect(store.rows[0]!.messageData).toEqual({
      createdCardFacts: [OWNER_TEAM],
    });
  });

  test("the facts kept are a copy: the list given can change after", async () => {
    const facts: Array<string> = [OWNER_TEAM];

    await WorkspaceLiveMessages.keepPosts({
      projectId: PROJECT_ID,
      messageKey: KEY,
      payloads: [channelPayload([...lead])],
      responses: POSTED,
      leadBlocksByWorkspaceType: new Map([[WorkspaceType.Slack, lead]]),
      createdCardFacts: facts,
    });

    facts.push(COMMANDER);

    expect(store.rows[0]!.messageData?.createdCardFacts).toEqual([OWNER_TEAM]);
  });
});
