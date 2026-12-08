import { afterEach, describe, expect, jest, test } from "@jest/globals";
import type { Mock, SpyInstance } from "jest-mock";
import WorkspaceProjectAuthToken from "../../../../Models/DatabaseModels/WorkspaceProjectAuthToken";
import UserService from "../../../../Server/Services/UserService";
import WorkspaceProjectAuthTokenService from "../../../../Server/Services/WorkspaceProjectAuthTokenService";
import WorkspaceUserAuthTokenService from "../../../../Server/Services/WorkspaceUserAuthTokenService";
import { MessageBlocksByWorkspaceType } from "../../../../Server/Services/WorkspaceNotificationRuleService";
import logger from "../../../../Server/Utils/Logger";
import WorkspaceUtil from "../../../../Server/Utils/Workspace/Workspace";
import WorkspacePostReads from "../../../../Server/Utils/Workspace/WorkspacePostReads";
import ObjectID from "../../../../Types/ObjectID";
import WorkspaceType from "../../../../Types/Workspace/WorkspaceType";
import { mdText } from "../../../../Utils/Markdown/FeedMarkdown";

/*
 * WHAT ONE MESSAGE READS ON ITS WAY OUT, READ ONCE (#12322).
 *
 * WorkspacePostReads keeps the answers of one message's questions - the
 * project's connections, its rules, the record - for that message only.
 * Driven end to end in MessageReadsRulesOnce.test.ts; these pin down how
 * it keeps them.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "12322000-0000-4000-8000-000000000001",
);

function connection(data: {
  workspaceType: WorkspaceType;
  authToken?: string | undefined;
}): WorkspaceProjectAuthToken {
  const projectAuth: WorkspaceProjectAuthToken =
    new WorkspaceProjectAuthToken();
  projectAuth.projectId = PROJECT_ID;
  projectAuth.workspaceType = data.workspaceType;

  if (data.authToken) {
    projectAuth.authToken = data.authToken;
  }

  return projectAuth;
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("once", () => {
  test("a question is read the first time it is asked, and answered from then on", async () => {
    const post: WorkspacePostReads = new WorkspacePostReads(PROJECT_ID);
    const read: Mock<() => Promise<Array<string>>> = jest.fn(
      async (): Promise<Array<string>> => {
        return ["rule-1"];
      },
    );

    expect(await post.once("rules|Slack|Incident", read)).toEqual(["rule-1"]);
    expect(await post.once("rules|Slack|Incident", read)).toEqual(["rule-1"]);
    expect(read).toHaveBeenCalledTimes(1);
  });

  test("two questions asked at once share one read", async () => {
    const post: WorkspacePostReads = new WorkspacePostReads(PROJECT_ID);
    let answer: (value: string) => void = (): void => {
      return undefined;
    };
    const read: Mock<() => Promise<string>> = jest.fn((): Promise<string> => {
      return new Promise<string>((resolve: (value: string) => void) => {
        answer = resolve;
      });
    });

    const first: Promise<string> = post.once("recordValues", read);
    const second: Promise<string> = post.once("recordValues", read);
    answer("the incident");

    expect(await Promise.all([first, second])).toEqual([
      "the incident",
      "the incident",
    ]);
    expect(read).toHaveBeenCalledTimes(1);
  });

  test("each question is read for itself", async () => {
    const post: WorkspacePostReads = new WorkspacePostReads(PROJECT_ID);

    expect(
      await post.once("rules|Slack|Incident", async () => {
        return "Slack's";
      }),
    ).toBe("Slack's");
    expect(
      await post.once("rules|MicrosoftTeams|Incident", async () => {
        return "Teams'";
      }),
    ).toBe("Teams'");
  });

  test("REGRESSION: a read that fails is not kept - whoever asks next reads again", async () => {
    const post: WorkspacePostReads = new WorkspacePostReads(PROJECT_ID);
    let calls: number = 0;
    const read: () => Promise<string> = async (): Promise<string> => {
      calls++;

      if (calls === 1) {
        throw new Error("connection reset");
      }

      return "read again";
    };

    await expect(post.once("recordChannels|Slack", read)).rejects.toThrow(
      "connection reset",
    );
    expect(await post.once("recordChannels|Slack", read)).toBe("read again");
    expect(await post.once("recordChannels|Slack", read)).toBe("read again");
    expect(calls).toBe(2);
  });

  test("every message reads for itself", async () => {
    const read: Mock<() => Promise<string>> = jest.fn(
      async (): Promise<string> => {
        return "rules";
      },
    );

    await new WorkspacePostReads(PROJECT_ID).once("rules", read);
    await new WorkspacePostReads(PROJECT_ID).once("rules", read);

    expect(read).toHaveBeenCalledTimes(2);
  });
});

describe("the project's connections", () => {
  test("are read once for a message, and say which workspaces it is posted in", async () => {
    const getProjectAuths: SpyInstance<
      typeof WorkspaceProjectAuthTokenService.getProjectAuths
    > = jest
      .spyOn(WorkspaceProjectAuthTokenService, "getProjectAuths")
      .mockResolvedValue([
        connection({ workspaceType: WorkspaceType.Slack, authToken: "xoxb" }),
        connection({ workspaceType: WorkspaceType.MicrosoftTeams }),
      ]);

    const post: WorkspacePostReads = new WorkspacePostReads(PROJECT_ID);

    // Not read yet: not known.
    expect(post.getConnectedWorkspaceTypesRead()).toBeNull();

    await post.getProjectAuths();
    await post.getProjectAuths();

    expect(getProjectAuths).toHaveBeenCalledTimes(1);
    expect(getProjectAuths).toHaveBeenCalledWith({ projectId: PROJECT_ID });
    // Teams' connection holds no token: nothing is posted through it.
    expect(post.getConnectedWorkspaceTypesRead()).toEqual([
      WorkspaceType.Slack,
    ]);
  });

  test("a read that failed leaves which are connected not known", async () => {
    jest
      .spyOn(WorkspaceProjectAuthTokenService, "getProjectAuths")
      .mockRejectedValue(new Error("connection reset"));

    const post: WorkspacePostReads = new WorkspacePostReads(PROJECT_ID);

    await expect(post.getProjectAuths()).rejects.toThrow("connection reset");
    expect(post.getConnectedWorkspaceTypesRead()).toBeNull();
  });

  test("a project with none has no workspace to post in", async () => {
    jest
      .spyOn(WorkspaceProjectAuthTokenService, "getProjectAuths")
      .mockResolvedValue([]);

    const post: WorkspacePostReads = new WorkspacePostReads(PROJECT_ID);
    await post.getProjectAuths();

    expect(post.getConnectedWorkspaceTypesRead()).toEqual([]);
  });

  test("the workspaces posted in: each with a token, once, in the connections' order", () => {
    expect(
      WorkspacePostReads.getConnectedWorkspaceTypes([
        connection({
          workspaceType: WorkspaceType.Mattermost,
          authToken: "mattermost",
        }),
        connection({ workspaceType: WorkspaceType.MicrosoftTeams }),
        connection({ workspaceType: WorkspaceType.Slack, authToken: "xoxb" }),
        connection({ workspaceType: WorkspaceType.Slack, authToken: "xoxb-2" }),
      ]),
    ).toEqual([WorkspaceType.Mattermost, WorkspaceType.Slack]);
  });

  test("a log of a message's reads shows the project, never a token it read", async () => {
    jest
      .spyOn(WorkspaceProjectAuthTokenService, "getProjectAuths")
      .mockResolvedValue([
        connection({
          workspaceType: WorkspaceType.Slack,
          authToken: "xoxb-secret-token",
        }),
      ]);

    const post: WorkspacePostReads = new WorkspacePostReads(PROJECT_ID);
    await post.getProjectAuths();

    const logged: string = JSON.stringify({ post: post });

    expect(logged).toBe(
      JSON.stringify({ post: { projectId: PROJECT_ID.toString() } }),
    );
    expect(logged).not.toContain("xoxb-secret-token");
  });
});

describe("a message's lines said only for the workspaces it is posted in", () => {
  const userId: ObjectID = new ObjectID("12322000-0000-4000-8000-000000000002");

  function workspacesOf(
    blocks: Array<MessageBlocksByWorkspaceType>,
  ): Array<WorkspaceType> {
    return blocks.map((block: MessageBlocksByWorkspaceType): WorkspaceType => {
      return block.workspaceType;
    });
  }

  test("left out, every workspace - as before", async () => {
    // Matrix too, since #13453: it is one of every workspace.
    expect(
      workspacesOf(
        await WorkspaceUtil.getMessageBlocksByMarkdown({
          projectId: PROJECT_ID,
          userId: undefined,
          markdown: "✅ Resolved",
        }),
      ),
    ).toEqual([
      WorkspaceType.Slack,
      WorkspaceType.MicrosoftTeams,
      WorkspaceType.Mattermost,
      WorkspaceType.Matrix,
    ]);
  });

  test("named, only those - in the order of every workspace - and the author is looked up only there", async () => {
    const userAuths: SpyInstance<
      typeof WorkspaceUserAuthTokenService.getUserAuth
    > = jest
      .spyOn(WorkspaceUserAuthTokenService, "getUserAuth")
      .mockResolvedValue(null);
    jest
      .spyOn(UserService, "getUserMarkdownString")
      .mockResolvedValue(mdText`Ana Lee`);
    jest.spyOn(logger, "warn").mockImplementation((): void => {
      return undefined;
    });

    const blocks: Array<MessageBlocksByWorkspaceType> =
      await WorkspaceUtil.getMessageBlocksByMarkdown({
        projectId: PROJECT_ID,
        userId: userId,
        markdown: "resolved the incident",
        workspaceTypes: [WorkspaceType.Mattermost, WorkspaceType.Slack],
      });

    expect(workspacesOf(blocks)).toEqual([
      WorkspaceType.Slack,
      WorkspaceType.Mattermost,
    ]);
    expect(
      userAuths.mock.calls.map((call: Array<unknown>): unknown => {
        return (call[0] as { workspaceType: WorkspaceType }).workspaceType;
      }),
    ).toEqual([WorkspaceType.Slack, WorkspaceType.Mattermost]);

    // What each says is what it said before.
    expect(JSON.stringify(blocks)).toContain("Ana Lee");
    expect(JSON.stringify(blocks)).toContain("resolved the incident");
  });

  test("a workspace's own line is kept for it", async () => {
    const blocks: Array<MessageBlocksByWorkspaceType> =
      await WorkspaceUtil.getMessageBlocksByMarkdown({
        projectId: PROJECT_ID,
        userId: undefined,
        markdown: "Ana is on call",
        markdownByWorkspaceType: {
          [WorkspaceType.Slack]: "<@U0ANA> is on call",
        },
        workspaceTypes: [WorkspaceType.Slack],
      });

    expect(blocks).toEqual([
      {
        workspaceType: WorkspaceType.Slack,
        messageBlocks: [
          { _type: "WorkspacePayloadMarkdown", text: "<@U0ANA> is on call" },
        ],
      },
    ]);
  });
});
