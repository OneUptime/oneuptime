import { ServerSendingFailureScope } from "../ServerSending/ServerSendingStatus";

/*
 * WHOSE A REFUSAL OF TELEGRAM'S BOT API IS (#12941).
 *
 * Every Telegram message goes out through the server's own bot (Settings >
 * Telegram), and every failure of one used to say the server's Telegram was
 * failing - a person who blocked the bot included - until the next message
 * went out, while Admin Health told the admin to check the bot's
 * credentials. The Bot API's status says whose it is
 * (https://core.telegram.org/bots/api#making-requests):
 *
 *   - Recipient  one chat's: 403, the person blocked the bot, deleted their
 *                account, or never started a chat with it; 400 "chat not
 *                found" (or "user not found"), a chat id the bot cannot
 *                reach. Every other chat still gets its messages;
 *   - Throttled  429, Telegram asking the bot to slow down;
 *   - Server     401, a bot token Telegram does not accept, and any other
 *                answer, so a real outage is never hidden.
 *
 * React-free and server-safe.
 */

// The Bot API's words for a chat the bot cannot reach, on a 400.
const CHAT_NOT_FOUND: RegExp = /chat not found|user not found|peer_id_invalid/i;

export default class TelegramSendFailure {
  /*
   * Whose a refusal is, by the HTTP status the Bot API answered or the
   * error_code of its body, and its description.
   */
  public static getScope(data: {
    statusCode?: number | null | undefined;
    description?: string | null | undefined;
  }): ServerSendingFailureScope {
    const statusCode: number | null =
      typeof data.statusCode === "number" && Number.isInteger(data.statusCode)
        ? data.statusCode
        : null;

    if (statusCode === 403) {
      return ServerSendingFailureScope.Recipient;
    }

    if (statusCode === 400 && CHAT_NOT_FOUND.test(data.description || "")) {
      return ServerSendingFailureScope.Recipient;
    }

    if (statusCode === 429) {
      return ServerSendingFailureScope.Throttled;
    }

    return ServerSendingFailureScope.Server;
  }
}
