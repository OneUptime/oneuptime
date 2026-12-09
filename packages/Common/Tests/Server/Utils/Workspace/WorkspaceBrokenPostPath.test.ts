import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import WorkspaceProjectAuthToken from "../../../../Models/DatabaseModels/WorkspaceProjectAuthToken";
import WorkspaceProjectAuthTokenService from "../../../../Server/Services/WorkspaceProjectAuthTokenService";
import BlockedProjectNotifications from "../../../../Server/Utils/Notification/BlockedProjectNotifications";
import MicrosoftTeamsUtil from "../../../../Server/Utils/Workspace/MicrosoftTeams/MicrosoftTeams";
import SlackUtil from "../../../../Server/Utils/Workspace/Slack/Slack";
import { SlackRefusalException } from "../../../../Server/Utils/Workspace/Slack/SlackRefusal";
import WorkspaceUtil from "../../../../Server/Utils/Workspace/Workspace";
import { WorkspaceSendMessageResponse } from "../../../../Server/Utils/Workspace/WorkspaceBase";
import WorkspaceBrokenState, {
  WorkspacePostOutcome,
} from "../../../../Server/Utils/Workspace/WorkspaceBrokenState";
import ObjectID from "../../../../Types/ObjectID";
import WorkspaceMessagePayload from "../../../../Types/Workspace/WorkspaceMessagePayload";
import WorkspaceType from "../../../../Types/Workspace/WorkspaceType";

jest.mock("../../../../Server/Utils/Logger");

/*
 * HOW A MESSAGE'S POSTS WENT, HANDED ON ONCE ALL ARE MADE (#12939).
 *
 * WorkspaceUtil.postMessageToAllWorkspaceChannelsAsBot posts each payload
 * of a message with the project's connection to its workspace. What each
 * answered - or threw - goes to WorkspaceBrokenState in one go, after the
 * last post: a payload that failed outright still never stops the ones
 * after it, and one never asked of its workspace (not connected) says
 * nothing of a connection.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "c1293900-0000-4000-8000-0000000000b1",
);
const SLACK_CONNECTION_ID: ObjectID = new ObjectID(
  "c1293900-0000-4000-8000-0000000000c1",
);
const TEAMS_CONNECTION_ID: ObjectID = new ObjectID(
  "c1293900-0000-4000-8000-0000000000c2",
);

function payload(
  workspaceType: WorkspaceType,
  channel: string,
): WorkspaceMessagePayload {
  return {
    _type: "WorkspaceMessagePayload",
    workspaceType: workspaceType,
    channelNames: [channel],
    channelIds: [],
    messageBlocks: [],
    notificationRules: [
      { id: "c1293900-0000-4000-8000-0000000000e1", isBroken: false },
    ],
  };
}

function connection(data: {
  id: ObjectID;
  workspaceType: WorkspaceType;
  brokenSince?: Date | undefined;
}): WorkspaceProjectAuthToken {
  const auth: WorkspaceProjectAuthToken = new WorkspaceProjectAuthToken();
  auth.id = data.id;
  auth.projectId = PROJECT_ID;
  auth.workspaceType = data.workspaceType;
  auth.authToken = "token";
  auth.miscData = { botUserId: "B0BOT" } as never;

  if (data.brokenSince) {
    auth.brokenSince = data.brokenSince;
  }

  return auth;
}

function sent(
  workspaceType: WorkspaceType,
  channel: string,
): WorkspaceSendMessageResponse {
  return {
    workspaceType: workspaceType,
    threads: [
      {
        channel: { id: `C-${channel}`, name: channel, workspaceType },
        threadId: "1765000000.000100",
      },
    ],
    errors: [],
  };
}

let connections: Partial<Record<WorkspaceType, WorkspaceProjectAuthToken>> = {};
let recordPosts: SpyInstance<typeof WorkspaceBrokenState.recordPosts>;
let slackSend: SpyInstance<typeof SlackUtil.sendMessage>;

beforeEach(() => {
  connections = {};

  jest.spyOn(BlockedProjectNotifications, "isBlocked").mockResolvedValue(false);

  jest
    .spyOn(WorkspaceProjectAuthTokenService, "getProjectAuth")
    .mockImplementation((async (data: {
      workspaceType: WorkspaceType;
    }): Promise<WorkspaceProjectAuthToken | null> => {
      return connections[data.workspaceType] || null;
    }) as never);

  slackSend = jest.spyOn(SlackUtil, "sendMessage");

  jest
    .spyOn(MicrosoftTeamsUtil, "sendMessage")
    .mockResolvedValue(sent(WorkspaceType.MicrosoftTeams, "General"));

  recordPosts = jest
    .spyOn(WorkspaceBrokenState, "recordPosts")
    .mockResolvedValue(undefined);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("WorkspaceUtil.postMessageToAllWorkspaceChannelsAsBot", () => {
  test("hands every post's outcome on once, after the last post: what was answered, and what was thrown", async () => {
    connections[WorkspaceType.Slack] = connection({
      id: SLACK_CONNECTION_ID,
      workspaceType: WorkspaceType.Slack,
      brokenSince: new Date("2026-12-01T09:00:00.000Z"),
    });
    connections[WorkspaceType.MicrosoftTeams] = connection({
      id: TEAMS_CONNECTION_ID,
      workspaceType: WorkspaceType.MicrosoftTeams,
    });

    const refusal: SlackRefusalException = new SlackRefusalException(
      "token_revoked",
    );

    slackSend.mockRejectedValueOnce(refusal);
    slackSend.mockResolvedValueOnce(sent(WorkspaceType.Slack, "ops"));

    const responses: Array<WorkspaceSendMessageResponse> =
      await WorkspaceUtil.postMessageToAllWorkspaceChannelsAsBot({
        projectId: PROJECT_ID,
        messagePayloadsByWorkspace: [
          payload(WorkspaceType.Slack, "incidents"),
          payload(WorkspaceType.Slack, "ops"),
          payload(WorkspaceType.MicrosoftTeams, "General"),
        ],
      });

    // The first failing outright stopped neither post after it.
    expect(slackSend).toHaveBeenCalledTimes(2);
    expect(responses).toHaveLength(3);
    expect(responses[1]).toEqual(sent(WorkspaceType.Slack, "ops"));

    expect(recordPosts).toHaveBeenCalledTimes(1);

    const handed: { projectId: ObjectID; posts: Array<WorkspacePostOutcome> } =
      recordPosts.mock.calls[0]![0];

    expect(handed.projectId.toString()).toBe(PROJECT_ID.toString());
    expect(
      handed.posts.map((post: WorkspacePostOutcome) => {
        return {
          workspaceType: post.workspaceType,
          connectionId: post.connection.id?.toString(),
          isBroken: Boolean(post.connection.brokenSince),
          channel: post.payload.channelNames[0],
          thrown: post.thrown,
          threads: post.response?.threads.length,
        };
      }),
    ).toEqual([
      {
        workspaceType: WorkspaceType.Slack,
        connectionId: SLACK_CONNECTION_ID.toString(),
        isBroken: true,
        channel: "incidents",
        thrown: refusal,
        threads: undefined,
      },
      {
        workspaceType: WorkspaceType.Slack,
        connectionId: SLACK_CONNECTION_ID.toString(),
        isBroken: true,
        channel: "ops",
        thrown: undefined,
        threads: 1,
      },
      {
        workspaceType: WorkspaceType.MicrosoftTeams,
        connectionId: TEAMS_CONNECTION_ID.toString(),
        isBroken: false,
        channel: "General",
        thrown: undefined,
        threads: 1,
      },
    ]);
  });

  test("a workspace never asked - not connected - hands nothing on", async () => {
    slackSend.mockResolvedValue(sent(WorkspaceType.Slack, "incidents"));

    const responses: Array<WorkspaceSendMessageResponse> =
      await WorkspaceUtil.postMessageToAllWorkspaceChannelsAsBot({
        projectId: PROJECT_ID,
        messagePayloadsByWorkspace: [payload(WorkspaceType.Slack, "incidents")],
      });

    expect(responses[0]!.notSentReason).toBeTruthy();
    expect(slackSend).not.toHaveBeenCalled();
    expect(recordPosts).not.toHaveBeenCalled();
  });
});
