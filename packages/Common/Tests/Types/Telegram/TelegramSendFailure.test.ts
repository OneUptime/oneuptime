import TelegramSendFailure from "../../../Types/Telegram/TelegramSendFailure";
import { ServerSendingFailureScope } from "../../../Types/ServerSending/ServerSendingStatus";
import { describe, expect, test } from "@jest/globals";

/*
 * WHOSE A REFUSAL OF TELEGRAM'S BOT API IS (#12941).
 *
 * One person who blocked the server's bot put Telegram in Failing, and Admin
 * Health told the admin to check the bot's credentials. A chat the bot
 * cannot reach is that chat's; a token Telegram refuses is the server's.
 */

describe("whose a refusal is, by the Bot API's status", () => {
  test.each([
    "Forbidden: bot was blocked by the user",
    "Forbidden: user is deactivated",
    "Forbidden: bot can't initiate conversation with a user",
  ])("403 %s: that chat's", (description: string) => {
    expect(TelegramSendFailure.getScope({ statusCode: 403, description })).toBe(
      ServerSendingFailureScope.Recipient,
    );
  });

  test.each([
    "Bad Request: chat not found",
    "Bad Request: user not found",
    "Bad Request: PEER_ID_INVALID",
  ])("400 %s: that chat's", (description: string) => {
    expect(TelegramSendFailure.getScope({ statusCode: 400, description })).toBe(
      ServerSendingFailureScope.Recipient,
    );
  });

  test("401, a bot token Telegram does not accept: the server's", () => {
    expect(
      TelegramSendFailure.getScope({
        statusCode: 401,
        description: "Unauthorized",
      }),
    ).toBe(ServerSendingFailureScope.Server);
  });

  test("429, Telegram asking the bot to slow down", () => {
    expect(
      TelegramSendFailure.getScope({
        statusCode: 429,
        description: "Too Many Requests: retry after 5",
      }),
    ).toBe(ServerSendingFailureScope.Throttled);
  });

  test("any other answer, or none, is the server's: a real outage is never hidden", () => {
    expect(
      TelegramSendFailure.getScope({
        statusCode: 400,
        description: "Bad Request: message text is empty",
      }),
    ).toBe(ServerSendingFailureScope.Server);
    expect(TelegramSendFailure.getScope({ statusCode: 502 })).toBe(
      ServerSendingFailureScope.Server,
    );
    expect(TelegramSendFailure.getScope({})).toBe(
      ServerSendingFailureScope.Server,
    );
  });
});
