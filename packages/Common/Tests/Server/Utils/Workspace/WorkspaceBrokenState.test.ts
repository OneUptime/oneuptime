import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock } from "jest-mock";

/*
 * A SLACK, MICROSOFT TEAMS OR MATTERMOST CONNECTION, OR A RULE'S CHANNEL,
 * THAT STOPPED TAKING POSTS, WRITTEN DOWN (#12939; Mattermost's, #13055).
 *
 * How each post of a message went is written on the project's connection
 * and on the rules whose channel it was: marked once, with since when and
 * what the workspace said; cleared by the next post that goes out. The
 * project's owners and admins are emailed once each time the connection
 * breaks, by whichever server marks it first. Slack not answering now marks
 * nothing, and nothing here ever stops a post.
 *
 * The connections, the rules and the project are stood in for: every write
 * is kept, and a mark is claimed as the database claims it - only on a row
 * that is not marked yet.
 */

interface StoredRow {
  brokenSince: Date | null;
  brokenReason: string | null;
}

const connectionRows: Map<string, StoredRow> = new Map<string, StoredRow>();
const ruleRows: Map<string, StoredRow> = new Map<string, StoredRow>();
const writes: Array<{ table: string; id: string; data: StoredRow }> = [];
const sendEmailToOwnersAndWait: Mock = jest.fn();
const getUsersHolding: Mock = jest.fn();
const database: { isDown: boolean } = { isDown: false };

const rowService: (
  table: string,
  rows: Map<string, StoredRow>,
) => Record<string, unknown> = (
  table: string,
  rows: Map<string, StoredRow>,
): Record<string, unknown> => {
  return {
    updateColumnsByIdWithoutHooks: async (data: {
      id: { toString: () => string };
      data: StoredRow;
    }): Promise<void> => {
      if (database.isDown) {
        throw new Error("Postgres is away");
      }

      writes.push({ table: table, id: data.id.toString(), data: data.data });
      Object.assign(rows.get(data.id.toString())!, data.data);
    },
    compareAndSetColumnsByIdWithoutHooks: async (data: {
      id: { toString: () => string };
      data: StoredRow;
      expectedData: { brokenSince: Date | null };
    }): Promise<boolean> => {
      if (database.isDown) {
        throw new Error("Postgres is away");
      }

      const row: StoredRow = rows.get(data.id.toString())!;

      if (row.brokenSince !== data.expectedData.brokenSince) {
        return false;
      }

      writes.push({ table: table, id: data.id.toString(), data: data.data });
      Object.assign(row, data.data);
      return true;
    },
  };
};

jest.mock(
  "../../../../Server/Services/WorkspaceProjectAuthTokenService",
  () => {
    return {
      __esModule: true,
      default: rowService("connection", connectionRows),
    };
  },
);

jest.mock(
  "../../../../Server/Services/WorkspaceNotificationRuleService",
  () => {
    return {
      __esModule: true,
      default: rowService("rule", ruleRows),
    };
  },
);

jest.mock("../../../../Server/Services/ProjectService", () => {
  return {
    __esModule: true,
    default: {
      findOneById: async (): Promise<unknown> => {
        return { name: "Acme <Production>" };
      },
      getUsersHolding: (...args: Array<unknown>): unknown => {
        return getUsersHolding(...args);
      },
      sendEmailToOwnersAndWait: (...args: Array<unknown>): unknown => {
        return sendEmailToOwnersAndWait(...args);
      },
    },
  };
});

import WorkspaceBrokenState, {
  WorkspacePostOutcome,
} from "../../../../Server/Utils/Workspace/WorkspaceBrokenState";
import { WorkspaceSendMessageResponse } from "../../../../Server/Utils/Workspace/WorkspaceBase";
import {
  WorkspacePostRefusal,
  WorkspacePostRefusalScope,
} from "../../../../Server/Utils/Workspace/WorkspacePostRefusal";
import { SlackRefusalException } from "../../../../Server/Utils/Workspace/Slack/SlackRefusal";
import { MattermostRequestError } from "../../../../Server/Utils/Workspace/Mattermost/Mattermost";
import WorkspaceAppOutcomes, {
  WorkspaceAppOutcome,
} from "../../../../Server/Utils/Workspace/WorkspaceAppOutcomes";
import logger from "../../../../Server/Utils/Logger";
import ObjectID from "../../../../Types/ObjectID";
import Permission from "../../../../Types/Permission";
import WorkspaceMessagePayload, {
  WorkspacePayloadRule,
} from "../../../../Types/Workspace/WorkspaceMessagePayload";
import WorkspaceType from "../../../../Types/Workspace/WorkspaceType";

const PROJECT_ID: ObjectID = new ObjectID(
  "c1293900-0000-4000-8000-000000000001",
);
const SLACK_CONNECTION: string = "c1293900-0000-4000-8000-0000000000c1";
const TEAMS_CONNECTION: string = "c1293900-0000-4000-8000-0000000000c2";
const INCIDENTS_RULE: string = "c1293900-0000-4000-8000-0000000000a1";
const ALERTS_RULE: string = "c1293900-0000-4000-8000-0000000000a2";
const OWNER_ID: string = "c1293900-0000-4000-8000-0000000000e1";
const ADMIN_ID: string = "c1293900-0000-4000-8000-0000000000e2";

const EARLIER: Date = new Date("2026-12-01T09:00:00.000Z");

function payload(data: {
  channel: string;
  rules?: Array<WorkspacePayloadRule> | undefined;
  workspaceType?: WorkspaceType | undefined;
}): WorkspaceMessagePayload {
  return {
    _type: "WorkspaceMessagePayload",
    workspaceType: data.workspaceType || WorkspaceType.Slack,
    messageBlocks: [],
    channelNames: [data.channel],
    channelIds: [],
    ...(data.rules ? { notificationRules: data.rules } : {}),
  };
}

function posted(channel: string): WorkspaceSendMessageResponse {
  return {
    workspaceType: WorkspaceType.Slack,
    threads: [
      {
        channel: {
          id: `C-${channel}`,
          name: channel,
          workspaceType: WorkspaceType.Slack,
        },
        threadId: "1765000000.000100",
      },
    ],
  };
}

function refused(
  channel: string,
  refusal?: WorkspacePostRefusal | undefined,
): WorkspaceSendMessageResponse {
  return {
    workspaceType: WorkspaceType.Slack,
    threads: [],
    errors: [
      {
        channel: {
          id: `C-${channel}`,
          name: channel,
          workspaceType: WorkspaceType.Slack,
        },
        error: "Slack refused it.",
        ...(refusal ? { refusal: refusal } : {}),
      },
    ],
  };
}

function slackPost(data: {
  response?: WorkspaceSendMessageResponse | undefined;
  thrown?: unknown;
  channel?: string | undefined;
  rules?: Array<WorkspacePayloadRule> | undefined;
}): WorkspacePostOutcome {
  return {
    workspaceType: WorkspaceType.Slack,
    connection: {
      id: new ObjectID(SLACK_CONNECTION),
      brokenSince: connectionRows.get(SLACK_CONNECTION)!.brokenSince,
    } as WorkspacePostOutcome["connection"],
    payload: payload({
      channel: data.channel || "incidents",
      rules: data.rules,
    }),
    ...(data.response ? { response: data.response } : {}),
    ...(data.thrown !== undefined ? { thrown: data.thrown } : {}),
  };
}

function rule(id: string): WorkspacePayloadRule {
  return { id: id, isBroken: Boolean(ruleRows.get(id)!.brokenSince) };
}

async function record(posts: Array<WorkspacePostOutcome>): Promise<void> {
  await WorkspaceBrokenState.recordPosts({
    projectId: PROJECT_ID,
    posts: posts,
  });
}

const CONNECTION_REFUSAL: WorkspacePostRefusal = {
  scope: WorkspacePostRefusalScope.Connection,
  code: "token_revoked",
};

const ARCHIVED: WorkspacePostRefusal = {
  scope: WorkspacePostRefusalScope.Channel,
  code: "is_archived",
};

beforeEach(() => {
  connectionRows.clear();
  ruleRows.clear();
  writes.length = 0;
  database.isDown = false;

  connectionRows.set(SLACK_CONNECTION, {
    brokenSince: null,
    brokenReason: null,
  });
  connectionRows.set(TEAMS_CONNECTION, {
    brokenSince: null,
    brokenReason: null,
  });
  ruleRows.set(INCIDENTS_RULE, { brokenSince: null, brokenReason: null });
  ruleRows.set(ALERTS_RULE, { brokenSince: null, brokenReason: null });

  sendEmailToOwnersAndWait.mockReset();
  sendEmailToOwnersAndWait.mockImplementation(async () => {
    return 2;
  });

  getUsersHolding.mockReset();
  getUsersHolding.mockImplementation(async (...args: Array<unknown>) => {
    // The owner holds both; the admin only Project Admin.
    return args[1] === Permission.ProjectOwner
      ? [{ id: new ObjectID(OWNER_ID) }]
      : [{ id: new ObjectID(OWNER_ID) }, { id: new ObjectID(ADMIN_ID) }];
  });

  jest.spyOn(logger, "warn").mockImplementation((() => {
    return undefined;
  }) as never);
  jest.spyOn(logger, "error").mockImplementation((() => {
    return undefined;
  }) as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("the connection", () => {
  test("is marked, with Slack's words, when Slack refuses with a code of the connection's", async () => {
    await record([
      slackPost({ response: refused("incidents", CONNECTION_REFUSAL) }),
    ]);

    const row: StoredRow = connectionRows.get(SLACK_CONNECTION)!;

    expect(row.brokenSince).toBeInstanceOf(Date);
    expect(row.brokenReason).toBe("token_revoked");
  });

  test("is marked when the whole post threw Slack's refusal", async () => {
    await record([
      slackPost({ thrown: new SlackRefusalException("account_inactive") }),
    ]);

    expect(connectionRows.get(SLACK_CONNECTION)!.brokenReason).toBe(
      "account_inactive",
    );
  });

  test("tells the project's owners and admins once, each of them once, with Connect again", async () => {
    await record([
      slackPost({ response: refused("incidents", CONNECTION_REFUSAL) }),
    ]);

    expect(sendEmailToOwnersAndWait).toHaveBeenCalledTimes(1);

    const email: {
      projectId: ObjectID;
      owners: Array<{ id: ObjectID }>;
      subject: string;
      message: string;
    } = sendEmailToOwnersAndWait.mock.calls[0]![0] as never;

    expect(email.projectId.toString()).toBe(PROJECT_ID.toString());
    expect(
      email.owners.map((owner: { id: ObjectID }) => {
        return owner.id.toString();
      }),
    ).toEqual([OWNER_ID, ADMIN_ID]);
    expect(email.subject).toBe(
      "Slack stopped taking OneUptime's posts for Acme <Production>",
    );
    // The project's name is the project's own words: escaped in the HTML.
    expect(email.message).toContain("Acme &lt;Production&gt;");
    expect(email.message).toContain("Slack said: token_revoked");
    expect(email.message).toContain(
      `/${PROJECT_ID.toString()}/settings/slack-integration`,
    );
  });

  test("is not marked, nor anybody told, again while it stays broken: one email per episode", async () => {
    await record([
      slackPost({ response: refused("incidents", CONNECTION_REFUSAL) }),
    ]);
    const since: Date | null =
      connectionRows.get(SLACK_CONNECTION)!.brokenSince;

    await record([
      slackPost({ response: refused("incidents", CONNECTION_REFUSAL) }),
    ]);
    await record([
      slackPost({ thrown: new SlackRefusalException("invalid_auth") }),
    ]);

    expect(connectionRows.get(SLACK_CONNECTION)!.brokenSince).toBe(since);
    expect(connectionRows.get(SLACK_CONNECTION)!.brokenReason).toBe(
      "token_revoked",
    );
    expect(sendEmailToOwnersAndWait).toHaveBeenCalledTimes(1);
  });

  test("two servers marking it at once: only the one that claims the mark emails", async () => {
    // Another server marked it after this one read the connection.
    const post: WorkspacePostOutcome = slackPost({
      response: refused("incidents", CONNECTION_REFUSAL),
    });
    connectionRows.get(SLACK_CONNECTION)!.brokenSince = EARLIER;

    await record([post]);

    expect(sendEmailToOwnersAndWait).not.toHaveBeenCalled();
    expect(connectionRows.get(SLACK_CONNECTION)!.brokenSince).toBe(EARLIER);
  });

  test("is cleared by the next post that goes out, and a new episode tells them again", async () => {
    await record([
      slackPost({ response: refused("incidents", CONNECTION_REFUSAL) }),
    ]);
    await record([slackPost({ response: posted("incidents") })]);

    expect(connectionRows.get(SLACK_CONNECTION)).toEqual({
      brokenSince: null,
      brokenReason: null,
    });

    await record([
      slackPost({ response: refused("incidents", CONNECTION_REFUSAL) }),
    ]);

    expect(sendEmailToOwnersAndWait).toHaveBeenCalledTimes(2);
  });

  test("a post that goes out while it works writes nothing", async () => {
    await record([
      slackPost({
        response: posted("incidents"),
        rules: [rule(INCIDENTS_RULE)],
      }),
    ]);

    expect(writes).toEqual([]);
  });

  test("Slack not answering now - a rate limit, an outage - marks nothing", async () => {
    await record([
      slackPost({ thrown: new SlackRefusalException("ratelimited") }),
      slackPost({ thrown: new SlackRefusalException("service_unavailable") }),
      slackPost({ response: refused("incidents") }),
      slackPost({ thrown: new Error("socket hang up") }),
    ]);

    expect(writes).toEqual([]);
    expect(sendEmailToOwnersAndWait).not.toHaveBeenCalled();
  });

  test("a refusal of the connection says nothing of the rules' channels", async () => {
    await record([
      slackPost({
        response: refused("incidents", CONNECTION_REFUSAL),
        rules: [rule(INCIDENTS_RULE)],
      }),
    ]);

    expect(ruleRows.get(INCIDENTS_RULE)!.brokenSince).toBeNull();
  });

  test("an email that cannot be sent leaves the mark, and is logged", async () => {
    sendEmailToOwnersAndWait.mockImplementation(async () => {
      throw new Error("The mail service is away");
    });

    await record([
      slackPost({ response: refused("incidents", CONNECTION_REFUSAL) }),
    ]);

    expect(connectionRows.get(SLACK_CONNECTION)!.brokenSince).toBeInstanceOf(
      Date,
    );
    expect(logger.error).toHaveBeenCalled();
  });

  test("a project with nobody to tell is marked all the same", async () => {
    getUsersHolding.mockImplementation(async () => {
      return [];
    });

    await record([
      slackPost({ response: refused("incidents", CONNECTION_REFUSAL) }),
    ]);

    expect(connectionRows.get(SLACK_CONNECTION)!.brokenSince).toBeInstanceOf(
      Date,
    );
    expect(sendEmailToOwnersAndWait).not.toHaveBeenCalled();
  });
});

describe("the server's own Microsoft Teams bot refused (#13054)", () => {
  const told: Array<WorkspaceAppOutcome> = [];

  beforeEach(() => {
    told.length = 0;
    WorkspaceAppOutcomes.register(
      async (outcome: WorkspaceAppOutcome): Promise<void> => {
        told.push(outcome);
      },
    );
  });

  afterEach(() => {
    WorkspaceAppOutcomes.register(null);
  });

  function teamsPost(data: {
    response?: WorkspaceSendMessageResponse | undefined;
    thrown?: unknown;
  }): WorkspacePostOutcome {
    return {
      workspaceType: WorkspaceType.MicrosoftTeams,
      connection: {
        id: new ObjectID(TEAMS_CONNECTION),
        brokenSince: connectionRows.get(TEAMS_CONNECTION)!.brokenSince,
      } as WorkspacePostOutcome["connection"],
      payload: payload({
        channel: "Incidents",
        rules: [rule(INCIDENTS_RULE)],
        workspaceType: WorkspaceType.MicrosoftTeams,
      }),
      ...(data.response ? { response: data.response } : {}),
      ...(data.thrown !== undefined ? { thrown: data.thrown } : {}),
    };
  }

  // What the Bot Framework's connector throws: @azure/core-rest-pipeline's RestError.
  function botFrameworkRefusal(
    message: string,
    answer: { statusCode: number; code?: string | undefined },
  ): Error {
    const error: Error = new Error(message);
    error.name = "RestError";
    Object.assign(error, answer);
    return error;
  }

  const BOT_REFUSED: WorkspacePostRefusal = {
    scope: WorkspacePostRefusalScope.App,
    code: "401 Unauthorized",
  };

  test("a post the Bot Framework refused with a 401 marks no project's connection, nor its rule, and emails nobody", async () => {
    await record([
      teamsPost({
        thrown: botFrameworkRefusal(
          "Authorization has been denied for this request.",
          { statusCode: 401 },
        ),
      }),
    ]);

    expect(connectionRows.get(TEAMS_CONNECTION)).toEqual({
      brokenSince: null,
      brokenReason: null,
    });
    expect(ruleRows.get(INCIDENTS_RULE)!.brokenSince).toBeNull();
    expect(writes).toEqual([]);
    expect(sendEmailToOwnersAndWait).not.toHaveBeenCalled();
    expect(told).toEqual([
      {
        kind: "microsoft-teams-post",
        outcome: { isPosted: false, refusal: "401" },
      },
    ]);
  });

  test("a tenant's Teams admin turning the app off (403 BotDisabledByAdmin) is still that project's connection's", async () => {
    await record([
      teamsPost({
        thrown: botFrameworkRefusal(
          "The bot is disabled by the tenant admin.",
          {
            statusCode: 403,
            code: "BotDisabledByAdmin",
          },
        ),
      }),
    ]);

    expect(connectionRows.get(TEAMS_CONNECTION)!.brokenSince).toBeInstanceOf(
      Date,
    );
    expect(connectionRows.get(TEAMS_CONNECTION)!.brokenReason).toBe(
      "403 BotDisabledByAdmin",
    );
    expect(sendEmailToOwnersAndWait).toHaveBeenCalledTimes(1);
    expect(told).toEqual([]);
  });

  test("a refusal of the bot in a channel's answer tells OneUptime Health with the Bot Framework's words", async () => {
    await record([teamsPost({ response: refused("Incidents", BOT_REFUSED) })]);

    expect(connectionRows.get(TEAMS_CONNECTION)!.brokenSince).toBeNull();
    expect(ruleRows.get(INCIDENTS_RULE)!.brokenSince).toBeNull();
    expect(writes).toEqual([]);
    expect(sendEmailToOwnersAndWait).not.toHaveBeenCalled();
    expect(told).toEqual([
      {
        kind: "microsoft-teams-post",
        outcome: { isPosted: false, refusal: "401 Unauthorized" },
      },
    ]);
  });

  test("a Teams post that goes out tells it the bot is taken again; Slack's posts tell it nothing", async () => {
    await record([teamsPost({ response: posted("Incidents") })]);

    expect(told).toEqual([
      { kind: "microsoft-teams-post", outcome: { isPosted: true } },
    ]);

    told.length = 0;
    await record([slackPost({ response: posted("incidents") })]);

    expect(told).toEqual([]);
  });

  test("a connection marked before, by a refusal of the bot, is cleared by the next post that goes out", async () => {
    connectionRows.get(TEAMS_CONNECTION)!.brokenSince = EARLIER;
    connectionRows.get(TEAMS_CONNECTION)!.brokenReason = "401 Unauthorized";

    await record([teamsPost({ response: refused("Incidents", BOT_REFUSED) })]);

    // Still refused: left as it was, for the post that goes out to clear.
    expect(connectionRows.get(TEAMS_CONNECTION)!.brokenSince).toBe(EARLIER);

    await record([teamsPost({ response: posted("Incidents") })]);

    expect(connectionRows.get(TEAMS_CONNECTION)!.brokenSince).toBeNull();
  });
});

describe("a rule's channel", () => {
  test("is marked on each rule that names it, with the channel and Slack's words", async () => {
    await record([
      slackPost({
        response: refused("incidents", ARCHIVED),
        rules: [rule(INCIDENTS_RULE), rule(ALERTS_RULE)],
      }),
    ]);

    expect(ruleRows.get(INCIDENTS_RULE)!.brokenReason).toBe(
      "#incidents: is_archived",
    );
    expect(ruleRows.get(ALERTS_RULE)!.brokenReason).toBe(
      "#incidents: is_archived",
    );
    // A channel is the rule's to fix: the connection still works, and nobody is emailed.
    expect(connectionRows.get(SLACK_CONNECTION)!.brokenSince).toBeNull();
    expect(sendEmailToOwnersAndWait).not.toHaveBeenCalled();
  });

  test("stays marked with the time it was first refused", async () => {
    await record([
      slackPost({
        response: refused("incidents", ARCHIVED),
        rules: [rule(INCIDENTS_RULE)],
      }),
    ]);
    const since: Date | null = ruleRows.get(INCIDENTS_RULE)!.brokenSince;

    await record([
      slackPost({
        response: refused("incidents", ARCHIVED),
        rules: [rule(INCIDENTS_RULE)],
      }),
    ]);

    expect(ruleRows.get(INCIDENTS_RULE)!.brokenSince).toBe(since);
    expect(
      writes.filter((write: { table: string }) => {
        return write.table === "rule";
      }),
    ).toHaveLength(1);
  });

  test("is cleared by the next post that goes out in it", async () => {
    await record([
      slackPost({
        response: refused("incidents", ARCHIVED),
        rules: [rule(INCIDENTS_RULE)],
      }),
    ]);
    await record([
      slackPost({
        response: posted("incidents"),
        rules: [rule(INCIDENTS_RULE)],
      }),
    ]);

    expect(ruleRows.get(INCIDENTS_RULE)).toEqual({
      brokenSince: null,
      brokenReason: null,
    });
  });

  /*
   * A rule that names two channels, one of them archived: the message is
   * judged whole, so the channel that takes its posts never clears what
   * the other refused.
   */
  test("a rule with one channel refused and another taking its posts stays marked, message after message", async () => {
    for (let message: number = 0; message < 3; message++) {
      await record([
        slackPost({
          channel: "incidents",
          response: refused("incidents", ARCHIVED),
          rules: [rule(INCIDENTS_RULE)],
        }),
        slackPost({
          channel: "ops",
          response: posted("ops"),
          rules: [rule(INCIDENTS_RULE)],
        }),
      ]);

      expect(ruleRows.get(INCIDENTS_RULE)!.brokenReason).toBe(
        "#incidents: is_archived",
      );
    }

    expect(
      writes.filter((write: { table: string }) => {
        return write.table === "rule";
      }),
    ).toHaveLength(1);
  });

  test("a channel Slack has no answer for now is not marked, nor cleared", async () => {
    await record([
      slackPost({
        response: refused("incidents", ARCHIVED),
        rules: [rule(INCIDENTS_RULE)],
      }),
    ]);
    await record([
      slackPost({
        thrown: new SlackRefusalException("ratelimited"),
        rules: [rule(INCIDENTS_RULE)],
      }),
    ]);

    expect(ruleRows.get(INCIDENTS_RULE)!.brokenReason).toBe(
      "#incidents: is_archived",
    );
  });
});

/*
 * #13055: Mattermost's refusals are written down as Slack's and Microsoft
 * Teams' are. Its bot's token revoked marks the connection and tells the
 * owners and admins what to do in Mattermost; a channel that refuses the
 * bot marks the rules that post there.
 */
describe("a Mattermost connection", () => {
  const MATTERMOST_CONNECTION: string = "c1293900-0000-4000-8000-0000000000c3";

  const revoked: MattermostRequestError = new MattermostRequestError({
    message:
      "OneUptime's Mattermost bot token no longer works: it was revoked, or the bot was deactivated.",
    statusCode: 401,
    errorId: "api.context.session_expired.app_error",
  });

  function mattermostPost(data: {
    response?: WorkspaceSendMessageResponse | undefined;
    thrown?: unknown;
    channel?: string | undefined;
    rules?: Array<WorkspacePayloadRule> | undefined;
  }): WorkspacePostOutcome {
    return {
      workspaceType: WorkspaceType.Mattermost,
      connection: {
        id: new ObjectID(MATTERMOST_CONNECTION),
        brokenSince: connectionRows.get(MATTERMOST_CONNECTION)!.brokenSince,
      } as WorkspacePostOutcome["connection"],
      payload: payload({
        channel: data.channel || "incidents",
        rules: data.rules,
        workspaceType: WorkspaceType.Mattermost,
      }),
      ...(data.response ? { response: data.response } : {}),
      ...(data.thrown !== undefined ? { thrown: data.thrown } : {}),
    };
  }

  beforeEach(() => {
    connectionRows.set(MATTERMOST_CONNECTION, {
      brokenSince: null,
      brokenReason: null,
    });
  });

  test("its bot's token revoked marks it, and tells the owners and admins to make the bot a new access token", async () => {
    await record([mattermostPost({ thrown: revoked })]);

    expect(connectionRows.get(MATTERMOST_CONNECTION)!.brokenReason).toBe(
      "401 api.context.session_expired.app_error",
    );
    expect(sendEmailToOwnersAndWait).toHaveBeenCalledTimes(1);

    const email: { subject: string; message: string } = sendEmailToOwnersAndWait
      .mock.calls[0]![0] as never;

    expect(email.subject).toBe(
      "Mattermost stopped taking OneUptime's posts for Acme <Production>",
    );
    expect(email.message).toContain(
      "Mattermost said: 401 api.context.session_expired.app_error",
    );
    expect(email.message).toContain(
      "was revoked in Mattermost, or the bot account was deactivated. Create a new access token for the bot, then connect Mattermost again in Project Settings &gt; Workspace &gt; Mattermost",
    );
    // Slack's and Microsoft Teams' app is installed: Mattermost's is a bot of the project's own.
    expect(email.message).not.toContain("app was removed");
    expect(email.message).toContain(
      `/${PROJECT_ID.toString()}/settings/mattermost-integration`,
    );
  });

  test("a channel that refuses the bot marks the rules that post there, with Mattermost's words, and leaves the connection", async () => {
    await record([
      mattermostPost({
        channel: "secret",
        response: {
          workspaceType: WorkspaceType.Mattermost,
          threads: [],
          errors: [
            {
              channel: {
                id: "p".repeat(26),
                name: "secret",
                workspaceType: WorkspaceType.Mattermost,
              },
              error:
                "OneUptime's bot is not a member of the private Mattermost channel Secret.",
              refusal: {
                scope: WorkspacePostRefusalScope.Channel,
                code: "403 api.context.permissions.app_error",
              },
            },
          ],
        },
        rules: [rule(INCIDENTS_RULE)],
      }),
    ]);

    expect(ruleRows.get(INCIDENTS_RULE)!.brokenReason).toBe(
      "secret: 403 api.context.permissions.app_error",
    );
    expect(connectionRows.get(MATTERMOST_CONNECTION)!.brokenSince).toBeNull();
    expect(sendEmailToOwnersAndWait).not.toHaveBeenCalled();
  });

  test("is cleared by the next post that goes out", async () => {
    await record([mattermostPost({ thrown: revoked })]);
    await record([
      mattermostPost({
        response: {
          workspaceType: WorkspaceType.Mattermost,
          threads: [
            {
              channel: {
                id: "c".repeat(26),
                name: "incidents",
                workspaceType: WorkspaceType.Mattermost,
              },
              threadId: "m".repeat(26),
            },
          ],
        },
      }),
    ]);

    expect(connectionRows.get(MATTERMOST_CONNECTION)).toEqual({
      brokenSince: null,
      brokenReason: null,
    });
  });

  test("Mattermost not answering now marks nothing", async () => {
    await record([
      mattermostPost({
        thrown: new MattermostRequestError({
          message: "The Mattermost server could not answer just now.",
          statusCode: 503,
          errorId: "",
        }),
        rules: [rule(INCIDENTS_RULE)],
      }),
    ]);

    expect(connectionRows.get(MATTERMOST_CONNECTION)!.brokenSince).toBeNull();
    expect(ruleRows.get(INCIDENTS_RULE)!.brokenSince).toBeNull();
    expect(sendEmailToOwnersAndWait).not.toHaveBeenCalled();
  });
});

describe("never stopping a post", () => {
  test("a database that is away is logged, and recordPosts resolves", async () => {
    database.isDown = true;

    await expect(
      record([
        slackPost({ response: refused("incidents", CONNECTION_REFUSAL) }),
      ]),
    ).resolves.toBeUndefined();
    expect(logger.warn).toHaveBeenCalled();
  });
});

describe("Slack saying the app was uninstalled (markConnectionsBroken)", () => {
  test("marks each connection, tells each project once, and goes on past one that fails", async () => {
    connectionRows.delete(TEAMS_CONNECTION);

    await WorkspaceBrokenState.markConnectionsBroken({
      workspaceType: WorkspaceType.Slack,
      connections: [
        // Not stored: its write fails, and the next is marked all the same.
        {
          id: new ObjectID(TEAMS_CONNECTION),
          projectId: new ObjectID("c1293900-0000-4000-8000-000000000002"),
        },
        { id: new ObjectID(SLACK_CONNECTION), projectId: PROJECT_ID },
      ] as never,
      reason: "app_uninstalled",
    });

    expect(connectionRows.get(SLACK_CONNECTION)!.brokenReason).toBe(
      "app_uninstalled",
    );
    expect(sendEmailToOwnersAndWait).toHaveBeenCalledTimes(1);
    expect(logger.warn).toHaveBeenCalled();
  });

  test("a connection marked already is left as it is, and nobody is told again", async () => {
    connectionRows.get(SLACK_CONNECTION)!.brokenSince = EARLIER;
    connectionRows.get(SLACK_CONNECTION)!.brokenReason = "token_revoked";

    await WorkspaceBrokenState.markConnectionsBroken({
      workspaceType: WorkspaceType.Slack,
      connections: [
        { id: new ObjectID(SLACK_CONNECTION), projectId: PROJECT_ID },
      ] as never,
      reason: "app_uninstalled",
    });

    expect(connectionRows.get(SLACK_CONNECTION)).toEqual({
      brokenSince: EARLIER,
      brokenReason: "token_revoked",
    });
    expect(sendEmailToOwnersAndWait).not.toHaveBeenCalled();
  });
});
