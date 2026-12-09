import BadDataException from "../../../../Types/Exception/BadDataException";

/*
 * WHAT MATTERMOST ANSWERED A REFUSED CALL WITH, HOWEVER IT IS SAID (#13055).
 *
 * Mattermost refuses a call with an HTTP status and the id of its error
 * ("api.context.session_expired.app_error"), which MattermostRequestError
 * carries. Some refusals OneUptime says in words of its own - a private
 * channel the bot is not in, a team the bot was taken out of - and those
 * keep Mattermost's status and id too (MattermostChannelRefusedException),
 * so what a post's refusal says of the project's connection or of one
 * channel is read the same either way (WorkspacePostRefusal).
 *
 * Apart from Mattermost.ts, which throws them, so that what reads them
 * needs nothing else of it.
 */

// What Mattermost answered: its status, and its error's id ("" when it gave none).
export interface MattermostAnswer {
  statusCode: number;
  errorId: string;
}

/*
 * A channel Mattermost refused the bot, said in OneUptime's words, with
 * what Mattermost answered: "OneUptime's bot is not a member of the
 * private Mattermost channel …" for a 403.
 */
export class MattermostChannelRefusedException extends BadDataException {
  public readonly statusCode: number;
  public readonly errorId: string;

  public constructor(data: {
    message: string;
    statusCode: number;
    errorId: string;
  }) {
    super(data.message);
    this.statusCode = data.statusCode;
    this.errorId = data.errorId;
  }
}

export default class MattermostRefusal {
  /*
   * What Mattermost answered a call with, read from what the call threw:
   * a MattermostRequestError, or a MattermostChannelRefusedException. Null
   * when no answer came - the server unreachable, a timeout - or OneUptime
   * refused before asking.
   */
  public static getAnswer(error: unknown): MattermostAnswer | null {
    if (!error || typeof error !== "object") {
      return null;
    }

    const statusCode: unknown = (error as { statusCode?: unknown }).statusCode;
    const errorId: unknown = (error as { errorId?: unknown }).errorId;

    if (
      typeof statusCode !== "number" ||
      !Number.isInteger(statusCode) ||
      typeof errorId !== "string"
    ) {
      return null;
    }

    return {
      statusCode: statusCode,
      errorId: errorId.trim(),
    };
  }
}
