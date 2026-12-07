import {
  getEmailServerType,
  getGlobalEmailProviderServer,
  getGlobalSMTPConfig,
  getMetaWhatsAppConfig,
  getSendgridConfig,
  getTelegramConfig,
  getTwilioConfig,
  MetaWhatsAppConfig,
  SendGridConfig,
  TelegramConfig,
} from "../Config";
import ServerCredentialsChecks from "../Utils/ServerCredentialsChecks";
import MailService from "./MailService";
import GlobalConfig, {
  EmailServerType,
} from "Common/Models/DatabaseModels/GlobalConfig";
import GlobalConfigService from "Common/Server/Services/GlobalConfigService";
import logger from "Common/Server/Utils/Logger";
import ServerChannelSetup, {
  SERVER_CHANNEL_SETUP_SELECT,
} from "Common/Server/Utils/ServerSending/ServerChannelSetup";
import ServerSendingSettings from "Common/Server/Utils/ServerSending/ServerSendingSettings";
import ServerSendingStatus, {
  ServerCredentialsCheckedChannel,
} from "Common/Server/Utils/ServerSending/ServerSendingStatus";
import CaptureSpan from "Common/Server/Utils/Telemetry/CaptureSpan";
import CallAndSmsProviders from "Common/Types/CallAndSMS/CallAndSmsProvider";
import TwilioConfig from "Common/Types/CallAndSMS/TwilioConfig";
import EmailServer from "Common/Types/Email/EmailServer";
import MailTransportType from "Common/Types/Email/MailTransportType";
import BadDataException from "Common/Types/Exception/BadDataException";
import ObjectID from "Common/Types/ObjectID";
import ServerCredentialsCheck, {
  ServerCredentialsCheckOutcome,
  ServerCredentialsCheckResult,
} from "Common/Types/ServerSending/ServerCredentialsCheck";
import ServerSendingStatusUtil, {
  SERVER_EXTENDED_SENDING_CHANNELS,
  ServerExtendedSendingChannel,
  ServerSendingChannel,
  ServerSendingHealth,
  ServerSendingHealthChannel,
  ServerSendingHealthEntry,
} from "Common/Types/ServerSending/ServerSendingStatus";

/*
 * CHECKS THE SERVER'S OWN CREDENTIALS, WITHOUT SENDING (#12949).
 *
 * A channel's state changed only when something was sent, so on a quiet
 * server a rotated Twilio auth token, a suspended Twilio account, an
 * expired mail key, a revoked Telegram bot token or an expired WhatsApp
 * access token read "Working" until the page that failed. Each channel set
 * up on the server's own settings is now asked about once a day, and again
 * within five minutes of its settings being saved (a save forgets what the
 * channel remembered): one read-only request to its provider, the way its
 * sender reaches it (ServerCredentialsChecks), and never a message.
 *
 * What a check finds is written on the channel's health entry
 * (ServerSendingStatus.recordCredentialsCheck): a refusal turns it
 * Failing, in the provider's words, and is asked about again every hour
 * until a check or a send goes through; a check that went through never
 * counts as a message sent. SMS and calls through the same Twilio account
 * are one check. A server that sends SMS and calls through its own gateway
 * has no Twilio account to ask about, and push has no credentials of the
 * server's: neither is checked.
 *
 * Projects' own Twilio accounts and mail servers, Slack and Microsoft
 * Teams are not the server's own channels, and are not checked here.
 */

export const SERVER_CREDENTIALS_CHECK_JOB_NAME: string =
  "ServerSending:CheckServerCredentials";

// Every check, each of which takes at most 20 seconds, with room to spare.
export const SERVER_CREDENTIALS_CHECK_JOB_TIMEOUT_MS: number = 5 * 60 * 1000;

// One check: what it asks, and the channels whose entries it speaks for.
export interface ServerCredentialsCheckPlan {
  provider: string;
  channels: Array<ServerSendingHealthChannel>;
  // What the provider said; null when there turned out to be nothing to ask.
  check: () => Promise<ServerCredentialsCheckOutcome | null>;
}

// The row the checks are planned from: the settings, and what the server remembers.
const CHECK_SELECT: typeof SERVER_CHANNEL_SETUP_SELECT = {
  ...SERVER_CHANNEL_SETUP_SELECT,
  metaWhatsAppAccessToken: true,
  metaWhatsAppPhoneNumberId: true,
  telegramBotToken: true,
  serverSendingHealth: true,
};

const isServerSendingChannel: (
  channel: ServerSendingHealthChannel,
) => channel is ServerSendingChannel = (
  channel: ServerSendingHealthChannel,
): channel is ServerSendingChannel => {
  return (Object.values(ServerSendingChannel) as Array<string>).includes(
    channel,
  );
};

export default class ServerCredentialsCheckService {
  /*
   * Checks each channel whose last check is due (ServerCredentialsCheck.
   * isDue), one after another, and writes down what each found.
   */
  @CaptureSpan()
  public static async checkDue(data?: { now?: Date | undefined }): Promise<{
    checked: Array<string>;
  }> {
    const config: GlobalConfig | null = await GlobalConfigService.findOneById({
      id: ObjectID.getZeroObjectID(),
      select: CHECK_SELECT,
      props: {
        isRoot: true,
      },
    });

    const checked: Array<string> = [];

    if (!config) {
      return { checked: checked };
    }

    const now: Date = data?.now || new Date();
    const health: ServerSendingHealth = ServerSendingStatusUtil.readHealth(
      config.serverSendingHealth,
    );

    for (const plan of ServerCredentialsCheckService.getPlans(config)) {
      const isDue: boolean = plan.channels.some(
        (channel: ServerSendingHealthChannel): boolean => {
          return ServerCredentialsCheck.isDue(
            ServerCredentialsCheckService.getCurrentEntry(
              health,
              channel,
              config,
            ),
            now,
          );
        },
      );

      if (!isDue) {
        continue;
      }

      // The settings checked, as the write after the check compares them.
      const channels: Array<ServerCredentialsCheckedChannel> =
        plan.channels.map(
          (
            channel: ServerSendingHealthChannel,
          ): ServerCredentialsCheckedChannel => {
            return {
              channel: channel,
              fingerprint: isServerSendingChannel(channel)
                ? ServerSendingSettings.getFingerprints(channel, config)
                    ?.current || null
                : null,
            };
          },
        );

      let outcome: ServerCredentialsCheckOutcome | null;

      try {
        outcome = await plan.check();
      } catch (error) {
        /*
         * The settings refuse to be read as a send would read them: the
         * check could not ask, and says why, as the send would.
         */
        if (!(error instanceof BadDataException)) {
          logger.warn(
            `Could not check the credentials of ${plan.provider}: ${(error as Error)?.message || String(error)}`,
          );

          continue;
        }

        outcome = {
          result: ServerCredentialsCheckResult.Unchecked,
          reason: error.message,
        };
      }

      if (!outcome) {
        continue;
      }

      if (outcome.result === ServerCredentialsCheckResult.Refused) {
        logger.warn(
          `${plan.provider} refused this server's credentials when they were checked: ${outcome.reason || ""}`,
        );
      } else {
        logger.debug(
          `Checked the credentials of ${plan.provider}: ${outcome.result}${outcome.reason ? ` - ${outcome.reason}` : ""}`,
        );
      }

      await ServerSendingStatus.recordCredentialsCheck({
        channels: channels,
        outcome: outcome,
        now: now,
      });

      checked.push(plan.provider);
    }

    return { checked: checked };
  }

  /*
   * The checks the server's settings call for: one per account the server
   * sends through - Twilio's for SMS and calls, the email provider's,
   * WhatsApp's and Telegram's - on the channels set up to use it.
   */
  public static getPlans(
    config: GlobalConfig,
  ): Array<ServerCredentialsCheckPlan> {
    const plans: Array<ServerCredentialsCheckPlan> = [];

    // SMS and calls through the server's Twilio account: not its gateway.
    const twilioChannels: Array<ServerSendingHealthChannel> =
      CallAndSmsProviders.getGateway(config)
        ? []
        : [ServerSendingChannel.SMS, ServerSendingChannel.Call].filter(
            (channel: ServerSendingChannel): boolean => {
              return !ServerChannelSetup.getSetUpProblem(channel, config);
            },
          );

    if (twilioChannels.length > 0) {
      plans.push({
        provider: "Twilio",
        channels: twilioChannels,
        check: async (): Promise<ServerCredentialsCheckOutcome | null> => {
          const account: TwilioConfig | null = await getTwilioConfig();

          return account
            ? await ServerCredentialsChecks.checkTwilio(account)
            : null;
        },
      });
    }

    if (!ServerChannelSetup.getEmailSetUpProblem(config)) {
      plans.push({
        provider: "Email",
        channels: [ServerSendingChannel.Email],
        check: async (): Promise<ServerCredentialsCheckOutcome | null> => {
          return await ServerCredentialsCheckService.checkEmail();
        },
      });
    }

    for (const channel of SERVER_EXTENDED_SENDING_CHANNELS) {
      if (ServerChannelSetup.getExtendedSetUpProblem(channel, config)) {
        continue;
      }

      plans.push(
        channel === ServerExtendedSendingChannel.WhatsApp
          ? {
              provider: "WhatsApp",
              channels: [channel],
              check: async (): Promise<ServerCredentialsCheckOutcome> => {
                const whatsApp: MetaWhatsAppConfig =
                  await getMetaWhatsAppConfig();

                return await ServerCredentialsChecks.checkWhatsApp(whatsApp);
              },
            }
          : {
              provider: "Telegram",
              channels: [channel],
              check: async (): Promise<ServerCredentialsCheckOutcome> => {
                const telegram: TelegramConfig = await getTelegramConfig();

                return await ServerCredentialsChecks.checkTelegram(telegram);
              },
            },
      );
    }

    return plans;
  }

  /*
   * The server's email, checked through what it is sent with (MailService):
   * the Email Server Type picked, Custom SMTP when none is - over SMTP, or
   * through Microsoft Graph.
   */
  public static async checkEmail(): Promise<ServerCredentialsCheckOutcome | null> {
    const emailServerType: EmailServerType = await getEmailServerType();

    if (emailServerType === EmailServerType.Sendgrid) {
      const sendgrid: SendGridConfig | null = await getSendgridConfig();

      return sendgrid
        ? await ServerCredentialsChecks.checkSendGrid(sendgrid.apiKey)
        : null;
    }

    const transport: MailTransportType | null =
      MailService.getGlobalProviderTransport(emailServerType);

    if (transport) {
      const server: EmailServer = await getGlobalEmailProviderServer(transport);

      switch (transport) {
        case MailTransportType.AmazonSES:
          return await ServerCredentialsChecks.checkAmazonSes(server);
        case MailTransportType.Mailgun:
          return await ServerCredentialsChecks.checkMailgun(server);
        case MailTransportType.Postmark:
          return await ServerCredentialsChecks.checkPostmark(
            server.apiKey || "",
          );
        case MailTransportType.Resend:
          return await ServerCredentialsChecks.checkResend(server.apiKey || "");
        default:
          return null;
      }
    }

    const smtp: EmailServer | null = await getGlobalSMTPConfig();

    if (!smtp) {
      return null;
    }

    return smtp.transportType === MailTransportType.MicrosoftGraph
      ? await ServerCredentialsChecks.checkMicrosoftGraph(smtp)
      : await ServerCredentialsChecks.checkSmtp(smtp);
  }

  // What a channel remembers of the settings it sends with now.
  private static getCurrentEntry(
    health: ServerSendingHealth,
    channel: ServerSendingHealthChannel,
    config: GlobalConfig,
  ): ServerSendingHealthEntry {
    return isServerSendingChannel(channel)
      ? ServerSendingStatus.getCurrentEntry(health, channel, config)
      : ServerSendingStatusUtil.getEntry(health, channel);
  }
}
