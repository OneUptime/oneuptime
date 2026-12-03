import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import WorkspaceNotificationLog from "../../../Models/DatabaseModels/WorkspaceNotificationLog";
import WorkspaceProjectAuthToken from "../../../Models/DatabaseModels/WorkspaceProjectAuthToken";
import WorkspaceUserAuthToken from "../../../Models/DatabaseModels/WorkspaceUserAuthToken";
import IncidentService from "../../../Server/Services/IncidentService";
import UserService from "../../../Server/Services/UserService";
import WorkspaceNotificationLogService from "../../../Server/Services/WorkspaceNotificationLogService";
import WorkspaceNotificationRuleService from "../../../Server/Services/WorkspaceNotificationRuleService";
import WorkspaceProjectAuthTokenService from "../../../Server/Services/WorkspaceProjectAuthTokenService";
import WorkspaceUserAuthTokenService from "../../../Server/Services/WorkspaceUserAuthTokenService";
import SlackUtil from "../../../Server/Utils/Workspace/Slack/Slack";
import SlackUserNames from "../../../Server/Utils/Workspace/Slack/SlackUserNames";
import { WorkspaceSendMessageResponse } from "../../../Server/Utils/Workspace/WorkspaceBase";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import NotificationRuleWorkspaceChannel from "../../../Types/Workspace/NotificationRules/NotificationRuleWorkspaceChannel";
import WorkspaceMessagePayload, {
  WorkspacePayloadMarkdown,
} from "../../../Types/Workspace/WorkspaceMessagePayload";
import WorkspaceType from "../../../Types/Workspace/WorkspaceType";
import API from "../../../Utils/API";
import FeedMarkdown from "../../../Utils/Markdown/FeedMarkdown";
import FakeGlobalCacheStrings from "../TestingUtils/Redis/FakeGlobalCacheStrings";

/*
 * A note by somebody who linked their Slack account leads its message in
 * the incident's Slack channel with their name as Slack shows it. Slack was
 * asked for that name (users.info) before every message: an incident with
 * 20 notes from one responder asked 20 times, each before its note went out,
 * in the workspace's rate limit with the posts themselves (#12477). Now the
 * answer is remembered for a while (SlackUserNames), and a lookup Slack
 * refuses still leaves the note posted, led by the author's OneUptime name.
 * The whole path: from the note's feed item to the send into the channel.
 */

const projectId: ObjectID = ObjectID.generate();
const userId: ObjectID = ObjectID.generate();
const incidentId: ObjectID = ObjectID.generate();

const SLACK_CHANNEL: NotificationRuleWorkspaceChannel = {
  id: "C0INCIDENT42",
  name: "incident-42",
  workspaceType: WorkspaceType.Slack,
  notificationRuleId: "rule-2",
};

const NOTES: Array<string> = [
  "📄 posted **private note** for this [Incident #42](https://oneuptime.test/incidents/42):\n\nRestarted the primary database.",
  "📄 posted **private note** for this [Incident #42](https://oneuptime.test/incidents/42):\n\nReplica caught up.",
];

// A note's message as the channel gets it: the emoji, its author, the sentence.
function ledBy(note: string, author: string): string {
  return note.replace("📄 posted", `📄 ${author} posted`);
}

let redis: FakeGlobalCacheStrings;
let slackSendSpy: SpyInstance<typeof SlackUtil.sendMessage>;
let apiPostSpy: SpyInstance<typeof API.post>;
let projectAuthSpy: SpyInstance<
  typeof WorkspaceProjectAuthTokenService.getProjectAuth
>;

function thread(
  channel: NotificationRuleWorkspaceChannel,
): WorkspaceSendMessageResponse {
  return {
    workspaceType: channel.workspaceType,
    threads: [{ channel: channel, threadId: "thread-1" }],
  };
}

// The text of each message posted into the Slack channel, in order.
function postedTexts(): Array<string> {
  return slackSendSpy.mock.calls.map(
    (call: Parameters<typeof SlackUtil.sendMessage>): string => {
      const payload: WorkspaceMessagePayload = call[0].workspaceMessagePayload;

      return (payload.messageBlocks[0] as WorkspacePayloadMarkdown).text;
    },
  );
}

// How many times Slack was asked who somebody is.
function usersInfoCalls(): number {
  return apiPostSpy.mock.calls.filter(
    (call: Parameters<typeof API.post>): boolean => {
      return call[0].url.toString().endsWith("/api/users.info");
    },
  ).length;
}

// Slack answers users.info with this, and anything else plainly.
function slackAnswersUsersInfo(
  answer: () => HTTPResponse<JSONObject> | HTTPErrorResponse,
): void {
  apiPostSpy.mockImplementation((async (options: {
    url: { toString: () => string };
  }) => {
    if (options.url.toString().endsWith("/api/users.info")) {
      return answer();
    }

    return new HTTPResponse<JSONObject>(200, { ok: true }, {});
  }) as never);
}

async function postNote(note: string): Promise<void> {
  await WorkspaceNotificationRuleService.sendWorkspaceMarkdownNotification({
    projectId: projectId,
    notificationFor: { incidentId: incidentId },
    feedInfoInMarkdown: note,
    workspaceNotification: {
      sendWorkspaceNotification: true,
      authorUserId: userId,
    },
  });
}

beforeEach((): void => {
  redis = new FakeGlobalCacheStrings().install();

  projectAuthSpy = jest
    .spyOn(WorkspaceProjectAuthTokenService, "getProjectAuth")
    .mockImplementation(
      async (data: {
        workspaceType: WorkspaceType;
      }): Promise<WorkspaceProjectAuthToken | null> => {
        const token: WorkspaceProjectAuthToken =
          new WorkspaceProjectAuthToken();
        token.projectId = projectId;
        token.workspaceType = data.workspaceType;
        token.authToken = "xoxb-token";
        token.miscData = { botUserId: "B0BOT" } as never;
        return token;
      },
    );

  // The author linked their Slack account; nothing else.
  jest
    .spyOn(WorkspaceUserAuthTokenService, "getUserAuth")
    .mockImplementation(
      async (data: {
        workspaceType: WorkspaceType;
      }): Promise<WorkspaceUserAuthToken | null> => {
        if (data.workspaceType !== WorkspaceType.Slack) {
          return null;
        }

        const token: WorkspaceUserAuthToken = new WorkspaceUserAuthToken();
        token.workspaceUserId = "U0JANE";
        token.miscData = { userId: "U0JANE" } as never;
        return token;
      },
    );

  jest
    .spyOn(UserService, "getUserMarkdownString")
    .mockResolvedValue(FeedMarkdown.asMarkdown("**Jane Doe**"));

  // The incident's own Slack channel.
  jest
    .spyOn(IncidentService, "getWorkspaceChannelForIncident")
    .mockImplementation(
      async (data: {
        workspaceType?: WorkspaceType | null;
      }): Promise<Array<NotificationRuleWorkspaceChannel>> => {
        return data.workspaceType === WorkspaceType.Slack
          ? [SLACK_CHANNEL]
          : [];
      },
    );

  jest
    .spyOn(WorkspaceNotificationRuleService, "getMatchingNotificationRules")
    .mockResolvedValue([]);
  jest
    .spyOn(
      WorkspaceNotificationRuleService,
      "getExistingChatIdsBasedOnEventType",
    )
    .mockResolvedValue([]);

  slackSendSpy = jest
    .spyOn(SlackUtil, "sendMessage")
    .mockResolvedValue(thread(SLACK_CHANNEL));

  jest
    .spyOn(WorkspaceNotificationLogService, "create")
    .mockResolvedValue(new WorkspaceNotificationLog());

  // API.post is generic, and a spy on it is not: typed as the generic one.
  apiPostSpy = jest.spyOn(API, "post") as never;
});

afterEach((): void => {
  jest.restoreAllMocks();
  redis.clear();
});

describe("the Slack name a note's message leads with (#12477)", () => {
  test("REGRESSION: two notes by one person ask Slack who they are once, and both lead with their Slack name", async () => {
    slackAnswersUsersInfo(() => {
      return new HTTPResponse<JSONObject>(
        200,
        { ok: true, user: { id: "U0JANE", name: "jane" } },
        {},
      );
    });

    // How many times each note read the project's Slack connection.
    const projectAuthReads: Array<number> = [];

    for (const note of NOTES) {
      const readsBefore: number = projectAuthSpy.mock.calls.length;
      await postNote(note);
      projectAuthReads.push(projectAuthSpy.mock.calls.length - readsBefore);
    }

    expect(postedTexts()).toEqual([
      ledBy(NOTES[0]!, "@jane"),
      ledBy(NOTES[1]!, "@jane"),
    ]);
    expect(usersInfoCalls()).toBe(1);

    // The second read it once fewer: not to ask Slack for the name.
    expect(projectAuthReads[1]).toBe(projectAuthReads[0]! - 1);
  });

  test("Slack rate-limiting the lookup: both notes are still posted, led by the OneUptime name, and Slack is asked once", async () => {
    slackAnswersUsersInfo(() => {
      return new HTTPErrorResponse(
        429,
        { ok: false, error: "ratelimited" },
        {},
      );
    });

    for (const note of NOTES) {
      await postNote(note);
    }

    expect(postedTexts()).toEqual([
      ledBy(NOTES[0]!, "**Jane Doe**"),
      ledBy(NOTES[1]!, "**Jane Doe**"),
    ]);
    expect(usersInfoCalls()).toBe(1);
  });

  test("Slack answering again a minute after the failure: the next note leads with the Slack name", async () => {
    let isRateLimited: boolean = true;
    slackAnswersUsersInfo(() => {
      return isRateLimited
        ? new HTTPErrorResponse(429, { ok: false, error: "ratelimited" }, {})
        : new HTTPResponse<JSONObject>(
            200,
            { ok: true, user: { id: "U0JANE", name: "jane" } },
            {},
          );
    });

    await postNote(NOTES[0]!);

    isRateLimited = false;
    const later: number =
      Date.now() + SlackUserNames.NO_NAME_CACHE_SECONDS * 1000;
    jest.spyOn(Date, "now").mockReturnValue(later);

    await postNote(NOTES[1]!);

    expect(postedTexts()).toEqual([
      ledBy(NOTES[0]!, "**Jane Doe**"),
      ledBy(NOTES[1]!, "@jane"),
    ]);
    expect(usersInfoCalls()).toBe(2);
  });
});
