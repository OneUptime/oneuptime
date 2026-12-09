import { Host } from "../../EnvironmentConfig";
import GlobalConfigService from "../../Services/GlobalConfigService";
import { SERVER_CHANNEL_SETUP_SELECT } from "../ServerSending/ServerChannelSetup";
import ServerSendingStatus from "../ServerSending/ServerSendingStatus";
import CaptureSpan from "../Telemetry/CaptureSpan";
import ServerAlertReachReader, {
  SERVER_ALERT_SETTINGS_SELECT,
} from "./ServerAlertReachReader";
import ServerAlertSending, {
  ServerAlertSendOutcome,
} from "./ServerAlertSending";
import GlobalConfig from "../../../Models/DatabaseModels/GlobalConfig";
import Email from "../../../Types/Email";
import ObjectID from "../../../Types/ObjectID";
import Phone from "../../../Types/Phone";
import {
  ServerAlertChannel,
  ServerAlertSettings,
} from "../../../Types/ServerSending/ServerAlerts";
import {
  SERVER_ALERT_NOT_SENT_REASONS,
  ServerAlertTestResult,
} from "../../../Types/ServerSending/ServerAlertsAnswer";
import {
  ServerChannelStatus,
  ServerSendingChannel,
  ServerSendingState,
} from "../../../Types/ServerSending/ServerSendingStatus";

/*
 * THE OUTAGE NOTIFICATIONS CARD'S SEND TEST (#12787).
 *
 * A test through every way master admins chose, as an outage notification
 * goes (ServerAlertSending): a push to their devices, an SMS to the number
 * given, an email to the Admin Notification Email - and, where the master
 * admins' own email carries what nothing else takes, an email to the admin
 * who pressed it alone, rather than to every master admin. Each way is
 * tried whether or not the server thinks it works: a test is how a master
 * admin finds out, with what the provider said. A push turned off for the
 * whole server is not tried, and says so.
 */

export const SERVER_ALERT_TEST_TAG: string = "server-alert-test";

export const PUSH_TURNED_OFF: string =
  SERVER_ALERT_NOT_SENT_REASONS.pushTurnedOff;

export const NO_OWN_EMAIL: string = SERVER_ALERT_NOT_SENT_REASONS.noOwnEmail;

export const NOT_A_NUMBER: string = SERVER_ALERT_NOT_SENT_REASONS.notANumber;

export const NOT_AN_EMAIL: string = SERVER_ALERT_NOT_SENT_REASONS.notAnEmail;

// What a stored value reads as, or null when it does not read.
const readOrNull: <T>(read: () => T) => T | null = <T>(
  read: () => T,
): T | null => {
  try {
    return read();
  } catch {
    return null;
  }
};

// The test's words: a title, and a sentence short enough for an SMS.
export const getServerAlertTestText: (server: string) => {
  title: string;
  body: string;
} = (server: string): { title: string; body: string } => {
  return {
    title: `Test outage notification from ${server}`,
    body: `A test from ${server}: master admins are told this way when its email, probes or datastores stop working.`,
  };
};

export default class ServerAlertTest {
  @CaptureSpan()
  public static async send(data: {
    // The master admin who pressed Send Test.
    requesterEmail: Email | null;
  }): Promise<Array<ServerAlertTestResult>> {
    const config: GlobalConfig | null = await GlobalConfigService.findOneById({
      id: ObjectID.getZeroObjectID(),
      select: {
        ...SERVER_ALERT_SETTINGS_SELECT,
        ...SERVER_CHANNEL_SETUP_SELECT,
        serverSendingHealth: true,
      },
      props: { isRoot: true },
    });
    const settings: ServerAlertSettings =
      ServerAlertReachReader.getSettings(config);
    const text: { title: string; body: string } = getServerAlertTestText(
      Host || "OneUptime",
    );
    const results: Array<ServerAlertTestResult> = [];
    const add: (
      channel: ServerAlertChannel,
      outcome: ServerAlertSendOutcome,
    ) => void = (
      channel: ServerAlertChannel,
      outcome: ServerAlertSendOutcome,
    ): void => {
      results.push({
        channel: channel,
        took: outcome.took,
        said: outcome.said,
      });
    };

    if (settings.isPushOn) {
      const push: ServerChannelStatus = ServerSendingStatus.getStatusFrom(
        config,
        ServerSendingChannel.Push,
      );

      add(
        ServerAlertChannel.Push,
        push.state === ServerSendingState.NotSetUp
          ? { took: false, said: push.setUpProblem || PUSH_TURNED_OFF }
          : await ServerAlertSending.push({
              title: text.title,
              body: text.body,
              tag: SERVER_ALERT_TEST_TAG,
            }),
      );
    }

    if (settings.smsNumber) {
      const to: Phone | null = readOrNull<Phone>(() => {
        return new Phone(settings.smsNumber!);
      });

      add(
        ServerAlertChannel.SMS,
        to
          ? await ServerAlertSending.sms({ to: to, text: text.body })
          : { took: false, said: NOT_A_NUMBER },
      );
    }

    if (settings.adminNotificationEmail) {
      const to: Email | null = readOrNull<Email>(() => {
        return new Email(settings.adminNotificationEmail!);
      });

      add(
        ServerAlertChannel.Email,
        to
          ? await ServerAlertSending.email({
              to: to,
              title: text.title,
              body: text.body,
            })
          : { took: false, said: NOT_AN_EMAIL },
      );
    }

    if (settings.isMasterAdminsFallbackOn) {
      add(
        ServerAlertChannel.MasterAdmins,
        data.requesterEmail
          ? await ServerAlertSending.email({
              to: data.requesterEmail,
              title: text.title,
              body: text.body,
            })
          : { took: false, said: NO_OWN_EMAIL },
      );
    }

    return results;
  }
}
