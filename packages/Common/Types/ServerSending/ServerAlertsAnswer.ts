import { translationKey } from "../Translator";
import FindingAlertsUtil, {
  FINDING_ALERTS_STATE_KEY,
  FindingAlertFindingState,
  FindingAlertState,
} from "./FindingAlerts";
import ServerAlertReachUtil, { ServerAlertReach } from "./ServerAlertReach";
import ServerAlertsUtil, {
  ServerAlertChannel,
  ServerAlertCondition,
  ServerAlertSettings,
  ServerAlertState,
  ServerAlertSubject,
  ServerAlertSubjectState,
} from "./ServerAlerts";
import { ServerSendingStatusAnswer } from "./ServerSendingStatus";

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
 *
 * It answers too what each outage notification tells, when it last told
 * it, and where a message about it goes now (#12788, getTold): the card
 * lists every subject, so what master admins are told, and whom, is said
 * in one place.
 */

export const SERVER_ALERTS_ROUTE: string = "/global-config/server-alerts";
export const SERVER_ALERTS_TEST_ROUTE: string =
  "/global-config/server-alerts/test";

// What one subject last told, and where a message about it goes now (#12788).
export interface ServerAlertToldRow {
  subject: ServerAlertSubject;
  // What it last told: that it stopped, or that it was over; null: nothing yet.
  told: ServerAlertCondition | null;
  // When it last told it; null: never.
  toldAt: string | null;
  // The ways a message about it goes now, in the order they are tried.
  channels: Array<ServerAlertChannel>;
}

export interface ServerAlertsAnswer {
  // Null when it could not be read: the card then says nothing of it.
  reach: ServerAlertReach | null;
  /*
   * Every subject, in the card's order (#12788). Null when it could not be
   * read, and from an older server: the card then lists nothing.
   */
  told?: Array<ServerAlertToldRow> | null | undefined;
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

const isSubject: (value: unknown) => value is ServerAlertSubject = (
  value: unknown,
): value is ServerAlertSubject => {
  return Object.values(ServerAlertSubject).includes(
    value as ServerAlertSubject,
  );
};

const readTime: (value: unknown) => string | null = (
  value: unknown,
): string | null => {
  return typeof value === "string" && !Number.isNaN(Date.parse(value))
    ? value
    : null;
};

export default class ServerAlertsAnswerUtil {
  public static parseAnswer(value: unknown): ServerAlertsAnswer {
    const json: Record<string, unknown> =
      value && typeof value === "object" && !Array.isArray(value)
        ? (value as Record<string, unknown>)
        : {};

    return {
      reach: ServerAlertReachUtil.parse(json["reach"]),
      told: ServerAlertsAnswerUtil.parseTold(json["told"]),
    };
  }

  /*
   * What each subject last told (see ServerAlertToldRow), from what the job
   * keeps (GlobalConfig.serverAlertState), and where a message about it
   * goes now (ServerAlertsUtil.getChannels). OneUptime Health's findings
   * are told finding by finding: theirs is the last told of any. Every
   * subject, in the enum's order.
   */
  public static getTold(data: {
    serverAlertState: unknown;
    answer: ServerSendingStatusAnswer;
    settings: ServerAlertSettings;
  }): Array<ServerAlertToldRow> {
    const state: ServerAlertState = ServerAlertsUtil.readState(
      data.serverAlertState,
    );
    const findings: FindingAlertState = FindingAlertsUtil.readState(
      data.serverAlertState &&
        typeof data.serverAlertState === "object" &&
        !Array.isArray(data.serverAlertState)
        ? (data.serverAlertState as Record<string, unknown>)[
            FINDING_ALERTS_STATE_KEY
          ]
        : null,
    );

    let lastFinding: FindingAlertFindingState | null = null;

    for (const finding of Object.values(findings)) {
      if (
        finding.toldAt &&
        (!lastFinding?.toldAt ||
          Date.parse(finding.toldAt) > Date.parse(lastFinding.toldAt))
      ) {
        lastFinding = finding;
      }
    }

    return Object.values(ServerAlertSubject).map(
      (subject: ServerAlertSubject): ServerAlertToldRow => {
        const last: ServerAlertSubjectState | FindingAlertFindingState | null =
          subject === ServerAlertSubject.HealthFindings
            ? lastFinding
            : state[subject] || null;

        return {
          subject: subject,
          told: last?.toldAt ? last.told : null,
          toldAt: last?.toldAt || null,
          channels: ServerAlertsUtil.getChannels(
            subject,
            data.answer,
            data.settings,
          ),
        };
      },
    );
  }

  // Read strictly: a row it cannot read is left out; no list at all is null.
  public static parseTold(value: unknown): Array<ServerAlertToldRow> | null {
    if (!Array.isArray(value)) {
      return null;
    }

    const rows: Array<ServerAlertToldRow> = [];

    for (const row of value) {
      if (!row || typeof row !== "object" || Array.isArray(row)) {
        continue;
      }

      const entry: Record<string, unknown> = row as Record<string, unknown>;

      if (!isSubject(entry["subject"])) {
        continue;
      }

      const toldAt: string | null = readTime(entry["toldAt"]);
      const told: ServerAlertCondition | null =
        toldAt &&
        Object.values(ServerAlertCondition).includes(
          entry["told"] as ServerAlertCondition,
        )
          ? (entry["told"] as ServerAlertCondition)
          : null;

      rows.push({
        subject: entry["subject"],
        told: told,
        toldAt: told ? toldAt : null,
        channels: Array.isArray(entry["channels"])
          ? (entry["channels"] as Array<unknown>).filter(isChannel)
          : [],
      });
    }

    return rows;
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
