import { describe, expect, test } from "@jest/globals";
import WorkspacePostRefusalUtil, {
  WorkspacePostRefusal,
  WorkspacePostRefusalScope,
} from "../../../../Server/Utils/Workspace/WorkspacePostRefusal";
import { SlackRefusalException } from "../../../../Server/Utils/Workspace/Slack/SlackRefusal";
import { MattermostRequestError } from "../../../../Server/Utils/Workspace/Mattermost/Mattermost";
import { MattermostChannelRefusedException } from "../../../../Server/Utils/Workspace/Mattermost/MattermostRefusal";
import {
  SLACK_NOT_CONNECTED_ERRORS,
  SLACK_UNAVAILABLE_ERRORS,
} from "../../../../Server/Utils/Workspace/Slack/SlackChannelMembers";
import BadDataException from "../../../../Types/Exception/BadDataException";
import WorkspaceType from "../../../../Types/Workspace/WorkspaceType";

/*
 * WHAT A REFUSED POST SAYS OF THE PROJECT'S CONNECTION OR OF ONE CHANNEL
 * (#12939).
 *
 * The answers Slack, Microsoft Teams and Mattermost (#13055) refuse a post
 * with, read as the connection's (every post fails until it is connected
 * again), one channel's (that rule's posts fail), or neither (they could
 * not answer now): only the first two are written down.
 */

const connection: (code: string) => WorkspacePostRefusal = (
  code: string,
): WorkspacePostRefusal => {
  return { scope: WorkspacePostRefusalScope.Connection, code: code };
};

const channel: (code: string) => WorkspacePostRefusal = (
  code: string,
): WorkspacePostRefusal => {
  return { scope: WorkspacePostRefusalScope.Channel, code: code };
};

const serverApp: (code: string) => WorkspacePostRefusal = (
  code: string,
): WorkspacePostRefusal => {
  return { scope: WorkspacePostRefusalScope.App, code: code };
};

/*
 * What the Bot Framework's connector throws for a refused call
 * (@azure/core-rest-pipeline's RestError): an Error named "RestError",
 * with the status and code of its own, or the code in the parsed body.
 */
function botFrameworkRefusal(data: {
  statusCode: number;
  code?: string | undefined;
  bodyCode?: string | undefined;
  message: string;
}): Error {
  const error: Error = new Error(data.message);
  error.name = "RestError";

  Object.assign(error, {
    statusCode: data.statusCode,
    ...(data.code ? { code: data.code } : {}),
    ...(data.bodyCode
      ? { details: { error: { code: data.bodyCode, message: data.message } } }
      : {}),
  });

  return error;
}

describe("a Slack refusal", () => {
  test.each([
    "token_revoked",
    "invalid_auth",
    "account_inactive",
    "not_authed",
    "token_expired",
    "missing_scope",
    "not_allowed_token_type",
  ])("%s is the connection's: every post fails", (code: string) => {
    expect(WorkspacePostRefusalUtil.ofSlackCode(code)).toEqual(
      connection(code),
    );
  });

  test.each(["is_archived", "channel_not_found", "not_in_channel"])(
    "%s is the rule's channel's",
    (code: string) => {
      expect(WorkspacePostRefusalUtil.ofSlackCode(code)).toEqual(channel(code));
    },
  );

  test("team_access_not_granted is one workspace of the organization's: the rule's, not the connection's", () => {
    expect(SLACK_NOT_CONNECTED_ERRORS).toContain("team_access_not_granted");
    expect(
      WorkspacePostRefusalUtil.ofSlackCode("team_access_not_granted"),
    ).toEqual(channel("team_access_not_granted"));
  });

  test("every other not-connected answer is the connection's", () => {
    for (const code of SLACK_NOT_CONNECTED_ERRORS) {
      if (code === "team_access_not_granted") {
        continue;
      }

      expect(WorkspacePostRefusalUtil.ofSlackCode(code)?.scope).toBe(
        WorkspacePostRefusalScope.Connection,
      );
    }
  });

  test("Slack not answering now - a rate limit, an outage - marks nothing", () => {
    expect(SLACK_UNAVAILABLE_ERRORS).toEqual(
      expect.arrayContaining(["ratelimited", "service_unavailable"]),
    );

    for (const code of [...SLACK_UNAVAILABLE_ERRORS, "http_503", "http_429"]) {
      expect(WorkspacePostRefusalUtil.ofSlackCode(code)).toBeNull();
    }
  });

  test("an answer it does not know, or none, marks nothing", () => {
    for (const code of [
      "msg_too_long",
      "no_text",
      "",
      "   ",
      null,
      undefined,
    ]) {
      expect(WorkspacePostRefusalUtil.ofSlackCode(code)).toBeNull();
    }
  });

  test("is read from what a Slack call throws", () => {
    expect(
      WorkspacePostRefusalUtil.ofSlack(
        new SlackRefusalException("token_revoked"),
      ),
    ).toEqual(connection("token_revoked"));
    expect(
      WorkspacePostRefusalUtil.ofSlack(
        new SlackRefusalException("is_archived"),
      ),
    ).toEqual(channel("is_archived"));
    expect(
      WorkspacePostRefusalUtil.ofSlack(
        new SlackRefusalException("ratelimited"),
      ),
    ).toBeNull();
    expect(
      WorkspacePostRefusalUtil.ofSlack(new Error("socket hang up")),
    ).toBeNull();
  });

  test("of() reads Slack's for a Slack post, and a Slack refusal is no answer of Mattermost's", () => {
    expect(
      WorkspacePostRefusalUtil.of({
        workspaceType: WorkspaceType.Slack,
        error: new SlackRefusalException("account_inactive"),
      }),
    ).toEqual(connection("account_inactive"));
    expect(
      WorkspacePostRefusalUtil.of({
        workspaceType: WorkspaceType.Mattermost,
        error: new SlackRefusalException("account_inactive"),
      }),
    ).toBeNull();
  });
});

describe("a Microsoft Teams refusal", () => {
  test("a 401 that is not the Bot Framework's - Microsoft Graph's, with the project's own token - is the connection's", () => {
    expect(
      WorkspacePostRefusalUtil.ofMicrosoftTeams({
        statusCode: 401,
        code: "InvalidAuthenticationToken",
        message: "Access token has expired or is not yet valid.",
      }),
    ).toEqual(connection("401 InvalidAuthenticationToken"));
  });

  /*
   * Every project posts as the one bot the server's settings name: the Bot
   * Framework refusing it is the server's to put right, and reconnecting a
   * project cannot help (#13054).
   */
  test("the Bot Framework refusing the bot itself - a 401, BotNotRegistered - is the server's app's, never a project's connection", () => {
    expect(
      WorkspacePostRefusalUtil.ofMicrosoftTeams(
        botFrameworkRefusal({
          statusCode: 401,
          code: "Unauthorized",
          message: "Authorization has been denied for this request.",
        }),
      ),
    ).toEqual(serverApp("401 Unauthorized"));
    expect(
      WorkspacePostRefusalUtil.ofMicrosoftTeams(
        botFrameworkRefusal({
          statusCode: 403,
          bodyCode: "BotNotRegistered",
          message: "The bot is not registered.",
        }),
      ),
    ).toEqual(serverApp("403 BotNotRegistered"));
    expect(
      WorkspacePostRefusalUtil.ofMicrosoftTeams(
        botFrameworkRefusal({
          statusCode: 401,
          message: "Authorization has been denied for this request.",
        }),
      )?.scope,
    ).toBe(WorkspacePostRefusalScope.App);
  });

  test("the Bot Framework's refusals of one tenant or one conversation stay theirs", () => {
    expect(
      WorkspacePostRefusalUtil.ofMicrosoftTeams(
        botFrameworkRefusal({
          statusCode: 403,
          code: "BotDisabledByAdmin",
          message: "The bot is disabled by the tenant admin.",
        }),
      ),
    ).toEqual(connection("403 BotDisabledByAdmin"));
    expect(
      WorkspacePostRefusalUtil.ofMicrosoftTeams(
        botFrameworkRefusal({
          statusCode: 404,
          code: "ConversationNotFound",
          message: "Conversation not found.",
        }),
      ),
    ).toEqual(channel("404 ConversationNotFound"));
  });

  test("a 403 from a Teams admin turning the app off is the connection's", () => {
    expect(
      WorkspacePostRefusalUtil.ofMicrosoftTeams({
        statusCode: 403,
        code: "BotDisabledByAdmin",
        message: "The bot is disabled by the tenant admin.",
      }),
    ).toEqual(connection("403 BotDisabledByAdmin"));
  });

  test("a bare 403 is the connection's: a permission it lacks", () => {
    expect(
      WorkspacePostRefusalUtil.ofMicrosoftTeams({
        statusCode: 403,
        message: "Forbidden",
      })?.scope,
    ).toBe(WorkspacePostRefusalScope.Connection);
  });

  test("a team the app is not in, or a channel that is gone, is the rule's channel's", () => {
    expect(
      WorkspacePostRefusalUtil.ofMicrosoftTeams({
        statusCode: 403,
        code: "BotNotInConversationRoster",
        message: "The bot is not part of the conversation roster.",
      }),
    ).toEqual(channel("403 BotNotInConversationRoster"));
    expect(
      WorkspacePostRefusalUtil.ofMicrosoftTeams({
        statusCode: 404,
        code: "ConversationNotFound",
        message: "Conversation not found.",
      }),
    ).toEqual(channel("404 ConversationNotFound"));
  });

  test("throttling and Microsoft's outages mark nothing", () => {
    for (const statusCode of [429, 500, 502, 503, 504]) {
      expect(
        WorkspacePostRefusalUtil.ofMicrosoftTeams({
          statusCode: statusCode,
          message: "Try again later.",
        }),
      ).toBeNull();
    }
  });

  /*
   * The server's own app credentials refused by Microsoft Entra stop every
   * project at once: the server's to put right (#12944), not a project's
   * to reconnect.
   */
  test("Microsoft Entra refusing the server's app credentials marks no project", () => {
    expect(
      WorkspacePostRefusalUtil.ofMicrosoftTeams({
        statusCode: 401,
        message:
          "AADSTS7000222: The provided client secret keys for app '00000000' are expired.",
      }),
    ).toBeNull();

    const tokenError: Error = new Error("invalid_client");
    tokenError.name = "ServerError";

    expect(WorkspacePostRefusalUtil.ofMicrosoftTeams(tokenError)).toBeNull();
  });

  test("OneUptime's own exceptions, and errors with no answer, mark nothing", () => {
    expect(
      WorkspacePostRefusalUtil.ofMicrosoftTeams(
        new BadDataException("No team was picked for this rule."),
      ),
    ).toBeNull();
    expect(
      WorkspacePostRefusalUtil.ofMicrosoftTeams(new Error("socket hang up")),
    ).toBeNull();
    expect(WorkspacePostRefusalUtil.ofMicrosoftTeams(undefined)).toBeNull();
  });

  test("a very long answer is cut to what the column keeps", () => {
    const refusal: WorkspacePostRefusal | null =
      WorkspacePostRefusalUtil.ofMicrosoftTeams({
        statusCode: 401,
        code: "x".repeat(600),
      });

    expect(refusal?.scope).toBe(WorkspacePostRefusalScope.Connection);
    expect(refusal?.code.length).toBe(200);
  });
});

/*
 * #13055: Mattermost refuses a post with an HTTP status and the id of its
 * error (MattermostRequestError). A revoked token or a deactivated bot is
 * the connection's, an archived, private or deleted channel the rule's,
 * and Mattermost not answering now is neither.
 */
describe("a Mattermost refusal", () => {
  // What Mattermost.ts throws for a refused call.
  const answered: (
    statusCode: number,
    errorId: string,
  ) => MattermostRequestError = (
    statusCode: number,
    errorId: string,
  ): MattermostRequestError => {
    return new MattermostRequestError({
      message: `Mattermost refused the request. Mattermost said: HTTP ${statusCode}`,
      statusCode: statusCode,
      errorId: errorId,
    });
  };

  test("a 401 - the bot's access token revoked, the bot deactivated - is the connection's", () => {
    expect(
      WorkspacePostRefusalUtil.ofMattermost(
        answered(401, "api.context.session_expired.app_error"),
      ),
    ).toEqual(connection("401 api.context.session_expired.app_error"));
    // A 401 with no id of Mattermost's is the connection's all the same.
    expect(WorkspacePostRefusalUtil.ofMattermost(answered(401, ""))).toEqual(
      connection("401"),
    );
  });

  test("an archived channel, a 403 or a 404 is the rule's channel's", () => {
    expect(
      WorkspacePostRefusalUtil.ofMattermost(
        answered(400, "api.post.create_post.can_not_post_to_deleted.error"),
      ),
    ).toEqual(
      channel("400 api.post.create_post.can_not_post_to_deleted.error"),
    );
    expect(
      WorkspacePostRefusalUtil.ofMattermost(
        answered(403, "api.context.permissions.app_error"),
      ),
    ).toEqual(channel("403 api.context.permissions.app_error"));
    expect(
      WorkspacePostRefusalUtil.ofMattermost(
        answered(404, "app.channel.get.existing.app_error"),
      ),
    ).toEqual(channel("404 app.channel.get.existing.app_error"));
  });

  test("OneUptime's own words for a channel Mattermost refused keep Mattermost's answer", () => {
    expect(
      WorkspacePostRefusalUtil.ofMattermost(
        new MattermostChannelRefusedException({
          message:
            "OneUptime's bot is not a member of the private Mattermost channel Secret. Add the bot to the channel in Mattermost, then try again.",
          statusCode: 403,
          errorId: "api.context.permissions.app_error",
        }),
      ),
    ).toEqual(channel("403 api.context.permissions.app_error"));
  });

  test("Mattermost not answering now - a 429, a 5xx - marks nothing", () => {
    for (const statusCode of [429, 500, 502, 503, 504]) {
      expect(
        WorkspacePostRefusalUtil.ofMattermost(answered(statusCode, "")),
      ).toBeNull();
    }
  });

  test("a refusal of the message itself, OneUptime's own exceptions and no answer at all mark nothing", () => {
    expect(
      WorkspacePostRefusalUtil.ofMattermost(
        answered(400, "model.post.is_valid.msg.app_error"),
      ),
    ).toBeNull();
    expect(WorkspacePostRefusalUtil.ofMattermost(answered(413, ""))).toBeNull();
    expect(
      WorkspacePostRefusalUtil.ofMattermost(
        new BadDataException(
          "Mattermost answered with a post OneUptime could not read.",
        ),
      ),
    ).toBeNull();
    expect(
      WorkspacePostRefusalUtil.ofMattermost(new Error("socket hang up")),
    ).toBeNull();
    expect(WorkspacePostRefusalUtil.ofMattermost(undefined)).toBeNull();
  });

  test("of() reads Mattermost's for a Mattermost post", () => {
    expect(
      WorkspacePostRefusalUtil.of({
        workspaceType: WorkspaceType.Mattermost,
        error: answered(401, "api.context.session_expired.app_error"),
      }),
    ).toEqual(connection("401 api.context.session_expired.app_error"));
  });

  test("a very long id is cut to what the column keeps", () => {
    expect(
      WorkspacePostRefusalUtil.ofMattermost(answered(403, "x".repeat(600)))
        ?.code.length,
    ).toBe(200);
  });
});
