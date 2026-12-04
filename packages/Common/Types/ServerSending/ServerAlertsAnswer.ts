import { translationKey } from "../Translator";
import ServerAlertReachUtil, { ServerAlertReach } from "./ServerAlertReach";
import { ServerAlertChannel } from "./ServerAlerts";

/*
 * WHAT THE OUTAGE NOTIFICATIONS CARD READS, AND ITS SEND TEST (#12787).
 *
 * GET /global-config/server-alerts answers whom outage notifications reach
 * now (ServerAlertReach): the card says how many devices push reaches, and
 * when nobody would be told that the server's email stopped working.
 *
 * POST /global-config/server-alerts/test sends a test through every way
 * master admins chose, and answers, for each, whether it took the message
 * and what the provider or the server said when it did not. The master
 * admins' own email is tried on the admin who pressed it alone.
 *
 * Master admins only. Read strictly: what an older or a broken answer
 * leaves out reaches nobody and took nothing.
 */

export const SERVER_ALERTS_ROUTE: string = "/global-config/server-alerts";
export const SERVER_ALERTS_TEST_ROUTE: string =
  "/global-config/server-alerts/test";

export interface ServerAlertsAnswer {
  // Null when it could not be read: the card then says nothing of it.
  reach: ServerAlertReach | null;
}

// How one way took the test.
export interface ServerAlertTestResult {
  channel: ServerAlertChannel;
  took: boolean;
  // Why not, in the provider's or the server's words; null when it took it.
  said: string | null;
}

export interface ServerAlertTestAnswer {
  results: Array<ServerAlertTestResult>;
}

/*
 * Why a way did not take it, in the server's own words: the card shows
 * these in the reader's language, and a provider's words as they came.
 */
export const SERVER_ALERT_NOT_SENT_REASONS: {
  noReason: string;
  noMasterAdminDevice: string;
  pushTurnedOff: string;
  noOwnEmail: string;
  notANumber: string;
  notAnEmail: string;
} = {
  noReason: translationKey("No reason was given."),
  noMasterAdminDevice: translationKey(
    "No master admin has a device push reaches: sign in to the OneUptime app as a master admin.",
  ),
  pushTurnedOff: translationKey(
    "Push notifications are turned off on this server.",
  ),
  noOwnEmail: translationKey("Your account has no email address."),
  notANumber: translationKey("The number to text is not a phone number."),
  notAnEmail: translationKey(
    "The Admin Notification Email is not an email address.",
  ),
};

const isChannel: (value: unknown) => value is ServerAlertChannel = (
  value: unknown,
): value is ServerAlertChannel => {
  return Object.values(ServerAlertChannel).includes(
    value as ServerAlertChannel,
  );
};

export default class ServerAlertsAnswerUtil {
  public static parseAnswer(value: unknown): ServerAlertsAnswer {
    const json: Record<string, unknown> =
      value && typeof value === "object" && !Array.isArray(value)
        ? (value as Record<string, unknown>)
        : {};

    return { reach: ServerAlertReachUtil.parse(json["reach"]) };
  }

  public static parseTestAnswer(value: unknown): ServerAlertTestAnswer {
    const json: Record<string, unknown> =
      value && typeof value === "object" && !Array.isArray(value)
        ? (value as Record<string, unknown>)
        : {};
    const rows: Array<unknown> = Array.isArray(json["results"])
      ? (json["results"] as Array<unknown>)
      : [];
    const results: Array<ServerAlertTestResult> = [];

    for (const row of rows) {
      if (!row || typeof row !== "object") {
        continue;
      }

      const entry: Record<string, unknown> = row as Record<string, unknown>;

      if (!isChannel(entry["channel"])) {
        continue;
      }

      results.push({
        channel: entry["channel"],
        took: entry["took"] === true,
        said:
          typeof entry["said"] === "string" && entry["said"].trim()
            ? entry["said"].trim().slice(0, 500)
            : null,
      });
    }

    return { results: results };
  }
}
