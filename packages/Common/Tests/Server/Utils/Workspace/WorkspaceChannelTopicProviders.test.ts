import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import MatrixUtil, {
  MatrixRequestError,
} from "../../../../Server/Utils/Workspace/Matrix/Matrix";
import MatrixConnection from "../../../../Server/Utils/Workspace/Matrix/MatrixConnection";
import MatrixRoomTopic from "../../../../Server/Utils/Workspace/Matrix/MatrixRoomTopic";
import MattermostUtil, {
  MattermostRequestError,
} from "../../../../Server/Utils/Workspace/Mattermost/Mattermost";
import MattermostChannelHeader from "../../../../Server/Utils/Workspace/Mattermost/MattermostChannelHeader";
import MattermostConnection from "../../../../Server/Utils/Workspace/Mattermost/MattermostConnection";
import SlackChannelTopic from "../../../../Server/Utils/Workspace/Slack/SlackChannelTopic";
import { WorkspaceChannelTopicNow } from "../../../../Server/Utils/Workspace/WorkspaceChannelTopicProvider";
import HTTPMethod from "../../../../Types/API/HTTPMethod";
import HTTPErrorResponse from "../../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../../Types/API/HTTPResponse";
import { JSONObject } from "../../../../Types/JSON";
import API from "../../../../Utils/API";
import WorkspaceChannelTopicText from "../../../../Utils/Workspace/WorkspaceChannelTopicText";

/*
 * HOW EACH WORKSPACE IS ASKED FOR A CHANNEL'S TOPIC, AND TOLD IT (#13788).
 *
 *   Slack       conversations.info / conversations.setTopic, scopes the app
 *               has already (channels:manage, groups:write); 250 characters;
 *               &, < and > sent escaped; who set it is its creator.
 *   Mattermost  GET /channels/{id} / PUT /channels/{id}/patch {header};
 *               1024 characters; Markdown and mentions escaped.
 *   Matrix      GET / PUT the room's m.room.topic state; plain text; a room
 *               OneUptime left answers 403.
 *
 * A channel that is archived, deleted or no longer OneUptime's to see has no
 * topic to keep: read answers null, and nothing is set there.
 */

const SLACK_TOKEN: string = "xoxb-test-token";
const SLACK_CHANNEL: string = "C0123456789";
const SLACK_BOT: string = "U0BOT00001";

const MATTERMOST_TOKEN: string = MattermostConnection.toAuthToken({
  serverUrl: "https://chat.example.com",
  accessToken: "bot-access-token-0123456789",
  teamId: "9tu4c3qtsfgeubgbfqnx5qgyhw",
  botUserId: "fyrf6fb5ijgqjdpsk1dw8nmfkh",
});
const MATTERMOST_CHANNEL: string = "4xp9fdt77pncbef59f4k1qe83o";

const MATRIX_TOKEN: string = MatrixConnection.toAuthToken({
  homeserverUrl: "https://matrix.example.com",
  accessToken: "syt_matrix_access_token_0123456789",
  botUserId: "@oneuptime:example.com",
});
const MATRIX_ROOM: string = "!incident42:example.com";

const TOPIC: string =
  "Critical Incident · Acknowledged · Incident Commander: Jane Doe · Payment API latency spike";

function slackAnswer(body: JSONObject): HTTPResponse<JSONObject> {
  return new HTTPResponse<JSONObject>(200, body, {});
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("a Slack channel's topic", () => {
  let post: SpyInstance<typeof API.post>;

  beforeEach(() => {
    post = jest.spyOn(API, "post") as unknown as SpyInstance<typeof API.post>;
    post.mockResolvedValue(slackAnswer({ ok: true }) as never);
  });

  test("is set with conversations.setTopic, as the app's bot", async () => {
    await SlackChannelTopic.write({
      authToken: SLACK_TOKEN,
      channelId: SLACK_CHANNEL,
      topic: TOPIC,
    });

    expect(post).toHaveBeenCalledTimes(1);

    const request: JSONObject = post.mock.calls[0]![0] as unknown as JSONObject;

    expect(request["url"]!.toString()).toBe(
      "https://slack.com/api/conversations.setTopic",
    );
    expect(request["data"]).toEqual({ channel: SLACK_CHANNEL, topic: TOPIC });
    expect((request["headers"] as JSONObject)["Authorization"]).toBe(
      `Bearer ${SLACK_TOKEN}`,
    );
    // Asked again when Slack is busy: nobody waits on a topic.
    expect((request["options"] as JSONObject)["retries"]).toBe(3);
    expect(
      (request["options"] as JSONObject)["retryOnlyOnRetryableErrors"],
    ).toBe(true);
  });

  test("a refusal is thrown with Slack's code, for the caller to log", async () => {
    post.mockResolvedValue(
      slackAnswer({ ok: false, error: "not_in_channel" }) as never,
    );

    await expect(
      SlackChannelTopic.write({
        authToken: SLACK_TOKEN,
        channelId: SLACK_CHANNEL,
        topic: TOPIC,
      }),
    ).rejects.toMatchObject({ slackCode: "not_in_channel" });
  });

  test("an HTTP error is thrown too", async () => {
    post.mockResolvedValue(
      new HTTPErrorResponse(
        503,
        { ok: false, error: "service_unavailable" },
        {},
      ) as never,
    );

    await expect(
      SlackChannelTopic.write({
        authToken: SLACK_TOKEN,
        channelId: SLACK_CHANNEL,
        topic: TOPIC,
      }),
    ).rejects.toBeTruthy();
  });

  test("is read with conversations.info, with who set it", async () => {
    post.mockResolvedValue(
      slackAnswer({
        ok: true,
        channel: {
          id: SLACK_CHANNEL,
          is_archived: false,
          topic: { value: TOPIC, creator: SLACK_BOT, last_set: 1700000000 },
        },
      }) as never,
    );

    const now: WorkspaceChannelTopicNow | null = await SlackChannelTopic.read({
      authToken: SLACK_TOKEN,
      channelId: SLACK_CHANNEL,
      botUserId: SLACK_BOT,
    });

    expect(now).toEqual({ topic: TOPIC, isSetByOneUptime: true });

    const request: JSONObject = post.mock.calls[0]![0] as unknown as JSONObject;

    expect(request["url"]!.toString()).toBe(
      "https://slack.com/api/conversations.info",
    );
    expect(request["data"]).toEqual({ channel: SLACK_CHANNEL });
  });

  test("a topic a person set is said to be theirs", async () => {
    post.mockResolvedValue(
      slackAnswer({
        ok: true,
        channel: {
          topic: { value: "Bridge: zoom.us/j/123", creator: "U0PERSON01" },
        },
      }) as never,
    );

    expect(
      await SlackChannelTopic.read({
        authToken: SLACK_TOKEN,
        channelId: SLACK_CHANNEL,
        botUserId: SLACK_BOT,
      }),
    ).toEqual({ topic: "Bridge: zoom.us/j/123", isSetByOneUptime: false });
  });

  test("who set it is not said when Slack or the connection does not say", async () => {
    post.mockResolvedValue(
      slackAnswer({ ok: true, channel: { topic: { value: "" } } }) as never,
    );

    expect(
      await SlackChannelTopic.read({
        authToken: SLACK_TOKEN,
        channelId: SLACK_CHANNEL,
        botUserId: SLACK_BOT,
      }),
    ).toEqual({ topic: "" });

    post.mockResolvedValue(
      slackAnswer({
        ok: true,
        channel: { topic: { value: TOPIC, creator: SLACK_BOT } },
      }) as never,
    );

    expect(
      await SlackChannelTopic.read({
        authToken: SLACK_TOKEN,
        channelId: SLACK_CHANNEL,
      }),
    ).toEqual({ topic: TOPIC });
  });

  test("an archived channel, or one Slack no longer shows the app, has no topic to keep", async () => {
    post.mockResolvedValue(
      slackAnswer({
        ok: true,
        channel: { is_archived: true, topic: { value: TOPIC } },
      }) as never,
    );

    expect(
      await SlackChannelTopic.read({
        authToken: SLACK_TOKEN,
        channelId: SLACK_CHANNEL,
        botUserId: SLACK_BOT,
      }),
    ).toBeNull();

    post.mockResolvedValue(
      slackAnswer({ ok: false, error: "channel_not_found" }) as never,
    );

    expect(
      await SlackChannelTopic.read({
        authToken: SLACK_TOKEN,
        channelId: SLACK_CHANNEL,
        botUserId: SLACK_BOT,
      }),
    ).toBeNull();
  });

  test("any other refusal to read is thrown", async () => {
    post.mockResolvedValue(
      slackAnswer({ ok: false, error: "invalid_auth" }) as never,
    );

    await expect(
      SlackChannelTopic.read({
        authToken: SLACK_TOKEN,
        channelId: SLACK_CHANNEL,
        botUserId: SLACK_BOT,
      }),
    ).rejects.toMatchObject({ slackCode: "invalid_auth" });
  });

  test("escapes &, < and > as Slack does, so a title shows as typed and mentions nobody", () => {
    expect(SlackChannelTopic.escape("R&D <!channel> <@U123> a > b")).toBe(
      "R&amp;D &lt;!channel&gt; &lt;@U123&gt; a &gt; b",
    );
  });

  test("reads a topic as it shows: escapes undone, on one line", () => {
    expect(SlackChannelTopic.normalize("  R&amp;D &lt;ops&gt;\n down  ")).toBe(
      "R&D <ops> down",
    );
    expect(
      SlackChannelTopic.normalize(SlackChannelTopic.escape("R&D <ops>")),
    ).toBe(SlackChannelTopic.normalize("R&D <ops>"));
  });

  test("a topic fits Slack's 250 characters as Slack stores it", () => {
    const topic: string = WorkspaceChannelTopicText.getTopic({
      facts: {
        severityName: "Critical Incident",
        stateName: "Identified",
        title: "R&D <-> QA ".repeat(40),
      },
      format: SlackChannelTopic.FORMAT,
    });

    expect(topic.length).toBeLessThanOrEqual(250);
    expect(
      topic.startsWith("Critical Incident · Identified · R&amp;D &lt;-&gt;"),
    ).toBe(true);
    expect(topic.endsWith("…")).toBe(true);
  });
});

describe("a Mattermost channel's header", () => {
  let callServer: SpyInstance<typeof MattermostUtil.callServer>;

  beforeEach(() => {
    callServer = jest.spyOn(
      MattermostUtil,
      "callServer",
    ) as unknown as SpyInstance<typeof MattermostUtil.callServer>;
    callServer.mockResolvedValue({} as never);
  });

  test("is set with a patch of the channel, as the bot", async () => {
    await MattermostChannelHeader.write({
      authToken: MATTERMOST_TOKEN,
      channelId: MATTERMOST_CHANNEL,
      topic: TOPIC,
    });

    expect(callServer).toHaveBeenCalledTimes(1);

    const call: JSONObject = callServer.mock.calls[0]![0] as JSONObject;

    expect(call["method"]).toBe(HTTPMethod.PUT);
    expect(call["path"]).toBe(`/api/v4/channels/${MATTERMOST_CHANNEL}/patch`);
    expect(call["body"]).toEqual({ header: TOPIC });
    expect(call["serverUrl"]).toBe("https://chat.example.com");
    expect(call["accessToken"]).toBe("bot-access-token-0123456789");
  });

  test("is read from the channel", async () => {
    callServer.mockResolvedValue({
      id: MATTERMOST_CHANNEL,
      header: TOPIC,
      delete_at: 0,
    } as never);

    expect(
      await MattermostChannelHeader.read({
        authToken: MATTERMOST_TOKEN,
        channelId: MATTERMOST_CHANNEL,
      }),
    ).toEqual({ topic: TOPIC });

    const call: JSONObject = callServer.mock.calls[0]![0] as JSONObject;

    expect(call["method"]).toBe(HTTPMethod.GET);
    expect(call["path"]).toBe(`/api/v4/channels/${MATTERMOST_CHANNEL}`);
  });

  test("a channel with no header has an empty one", async () => {
    callServer.mockResolvedValue({ id: MATTERMOST_CHANNEL } as never);

    expect(
      await MattermostChannelHeader.read({
        authToken: MATTERMOST_TOKEN,
        channelId: MATTERMOST_CHANNEL,
      }),
    ).toEqual({ topic: "" });
  });

  test("an archived channel, a deleted one or one the bot cannot see has no header to keep", async () => {
    callServer.mockResolvedValue({
      id: MATTERMOST_CHANNEL,
      header: TOPIC,
      delete_at: 1700000000000,
    } as never);

    expect(
      await MattermostChannelHeader.read({
        authToken: MATTERMOST_TOKEN,
        channelId: MATTERMOST_CHANNEL,
      }),
    ).toBeNull();

    for (const statusCode of [403, 404]) {
      callServer.mockRejectedValue(
        new MattermostRequestError({
          message: "Unable to find the channel.",
          statusCode: statusCode,
          errorId: "app.channel.get.existing.app_error",
        }),
      );

      expect(
        await MattermostChannelHeader.read({
          authToken: MATTERMOST_TOKEN,
          channelId: MATTERMOST_CHANNEL,
        }),
      ).toBeNull();
    }
  });

  test("any other refusal is thrown", async () => {
    callServer.mockRejectedValue(
      new MattermostRequestError({
        message: "Invalid or expired session.",
        statusCode: 401,
        errorId: "api.context.session_expired.app_error",
      }),
    );

    await expect(
      MattermostChannelHeader.read({
        authToken: MATTERMOST_TOKEN,
        channelId: MATTERMOST_CHANNEL,
      }),
    ).rejects.toBeInstanceOf(MattermostRequestError);
  });

  test("a channel id that is not Mattermost's is never put in a path", async () => {
    await expect(
      MattermostChannelHeader.write({
        authToken: MATTERMOST_TOKEN,
        channelId: "../users/me",
        topic: TOPIC,
      }),
    ).rejects.toBeTruthy();

    expect(callServer).not.toHaveBeenCalled();
  });

  test("escapes Markdown and breaks mentions, so a title shows as typed and notifies nobody", () => {
    const header: string = MattermostChannelHeader.escape(
      "Fix *prod* for @channel and @jane",
    );

    expect(header).toContain("\\*prod\\*");
    expect(header).not.toContain("@channel");
    expect(header).not.toContain("@jane");

    // A severity a project named "# SEV1" opens no heading: the header is a line.
    expect(MattermostChannelHeader.escape("# SEV1 · Ongoing")).not.toMatch(
      /^# /,
    );
  });

  test("a header fits Mattermost's 1024 characters as it is stored", () => {
    const header: string = WorkspaceChannelTopicText.getTopic({
      facts: { stateName: "Ongoing", title: "*bold* ".repeat(300) },
      format: MattermostChannelHeader.FORMAT,
    });

    expect(header.length).toBeLessThanOrEqual(1024);
    expect(header.endsWith("…")).toBe(true);
  });
});

describe("a Matrix room's topic", () => {
  let callServer: SpyInstance<typeof MatrixUtil.callServer>;

  beforeEach(() => {
    callServer = jest.spyOn(MatrixUtil, "callServer") as unknown as SpyInstance<
      typeof MatrixUtil.callServer
    >;
    callServer.mockResolvedValue({} as never);
  });

  test("is set as the room's m.room.topic state, as the bot", async () => {
    await MatrixRoomTopic.write({
      authToken: MATRIX_TOKEN,
      channelId: MATRIX_ROOM,
      topic: TOPIC,
    });

    expect(callServer).toHaveBeenCalledTimes(1);

    const call: JSONObject = callServer.mock.calls[0]![0] as JSONObject;

    expect(call["method"]).toBe(HTTPMethod.PUT);
    expect(call["path"]).toBe(
      `/_matrix/client/v3/rooms/${encodeURIComponent(MATRIX_ROOM)}/state/m.room.topic`,
    );
    expect(call["body"]).toEqual({ topic: TOPIC });
    expect(call["homeserverUrl"]).toBe("https://matrix.example.com");
    expect(call["accessToken"]).toBe("syt_matrix_access_token_0123456789");
  });

  test("is read from the room's state", async () => {
    callServer.mockResolvedValue({ topic: TOPIC } as never);

    expect(
      await MatrixRoomTopic.read({
        authToken: MATRIX_TOKEN,
        channelId: MATRIX_ROOM,
      }),
    ).toEqual({ topic: TOPIC });

    const call: JSONObject = callServer.mock.calls[0]![0] as JSONObject;

    expect(call["method"]).toBe(HTTPMethod.GET);
  });

  test("a room whose topic was never set has an empty one", async () => {
    callServer.mockRejectedValue(
      new MatrixRequestError({
        message: "Event not found.",
        statusCode: 404,
        errcode: "M_NOT_FOUND",
      }),
    );

    expect(
      await MatrixRoomTopic.read({
        authToken: MATRIX_TOKEN,
        channelId: MATRIX_ROOM,
      }),
    ).toEqual({ topic: "" });
  });

  test("a room OneUptime left - archived - has no topic to keep", async () => {
    callServer.mockRejectedValue(
      new MatrixRequestError({
        message: "You aren't a member of the room.",
        statusCode: 403,
        errcode: "M_FORBIDDEN",
      }),
    );

    expect(
      await MatrixRoomTopic.read({
        authToken: MATRIX_TOKEN,
        channelId: MATRIX_ROOM,
      }),
    ).toBeNull();
  });

  test("any other refusal is thrown", async () => {
    callServer.mockRejectedValue(
      new MatrixRequestError({
        message: "Unknown token.",
        statusCode: 401,
        errcode: "M_UNKNOWN_TOKEN",
      }),
    );

    await expect(
      MatrixRoomTopic.read({ authToken: MATRIX_TOKEN, channelId: MATRIX_ROOM }),
    ).rejects.toBeInstanceOf(MatrixRequestError);
  });

  test("a room id that is not Matrix's is never put in a path", async () => {
    await expect(
      MatrixRoomTopic.write({
        authToken: MATRIX_TOKEN,
        channelId: "not-a-room",
        topic: TOPIC,
      }),
    ).rejects.toBeTruthy();

    expect(callServer).not.toHaveBeenCalled();
  });

  test("is plain text, as Matrix clients read a topic", () => {
    expect(MatrixRoomTopic.FORMAT.escape("R&D <ops> *bold*")).toBe(
      "R&D <ops> *bold*",
    );
    expect(MatrixRoomTopic.normalize("  a\n b ")).toBe("a b");
  });
});
