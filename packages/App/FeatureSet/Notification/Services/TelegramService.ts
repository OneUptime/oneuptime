import {
  getMessageIdStatusMessage,
  TELEGRAM_MESSAGE_SENT_MESSAGE,
} from "Common/Types/OnCallDutyPolicy/OnCallSentLine";
import CaptureSpan from "Common/Server/Utils/Telemetry/CaptureSpan";
import {
  TelegramTextDefaultCostInCents,
  getTelegramConfig,
  TelegramConfig,
} from "../Config";
import BadDataException from "Common/Types/Exception/BadDataException";
import ObjectID from "Common/Types/ObjectID";
import TelegramMessage from "Common/Types/Telegram/TelegramMessage";
import {
  isValidTelegramBotToken,
  isValidTelegramWebhookSecret,
} from "Common/Types/Telegram/TelegramBotValidation";
import TelegramStatus from "Common/Types/TelegramStatus";
import { JSONObject } from "Common/Types/JSON";
import { IsBillingEnabled } from "Common/Server/EnvironmentConfig";
import NotificationService from "Common/Server/Services/NotificationService";
import ProjectService from "Common/Server/Services/ProjectService";
import UserOnCallLogTimelineService from "Common/Server/Services/UserOnCallLogTimelineService";
import { recordSendResult } from "Common/Server/Utils/OnCall/OnCallNotificationStatus";
import TelegramLogService from "Common/Server/Services/TelegramLogService";
import logger, { EXTERNAL_FAULT } from "Common/Server/Utils/Logger";
import ProjectNotificationChannelOwnerNotice from "Common/Server/Utils/ProjectNotificationChannelOwnerNotice";
import ProjectBalanceOwnerNotice from "Common/Server/Utils/ProjectBalanceOwnerNotice";
import MessagingBalance from "Common/Server/Utils/Billing/MessagingBalance";
import SafeHtml from "Common/Types/SafeHtml";
import {
  getProjectBalanceMessageNotSentReason,
  getProjectBalanceShortfallSentence,
  ProjectBalanceType,
} from "Common/Utils/Project/ProjectBalance";
import {
  getProjectNotificationChannelOffMessage,
  ProjectNotificationChannel,
} from "Common/Utils/Project/NotificationChannels";
import { REDACTED, redactLogString } from "Common/Server/Utils/LogRedaction";
import ServerSendingOutcomes from "Common/Server/Utils/ServerSending/ServerSendingOutcomes";
import {
  ServerExtendedSendingChannel,
  ServerSendingFailureScope,
} from "Common/Types/ServerSending/ServerSendingStatus";
import TelegramSendFailure from "Common/Types/Telegram/TelegramSendFailure";
import NotificationDeliveryReason, {
  NotificationDeliveryReasonSource,
} from "Common/Types/NotificationDelivery/NotificationDeliveryReason";
import Project from "Common/Models/DatabaseModels/Project";
import TelegramLog from "Common/Models/DatabaseModels/TelegramLog";
import API, { RequestOutcome } from "Common/Utils/API";
import { getNeverReachedRetryOptions } from "Common/Server/Utils/Notification/NeverReachedRequest";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import Protocol from "Common/Types/API/Protocol";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import {
  fitTelegramMessage,
  TelegramMessageText,
} from "Common/Utils/TelegramMessageFit";
import NotificationDeliveryMetrics, {
  NotificationDeliveryChannel,
  NotificationDeliveryProvider,
  NotificationDispatch,
} from "Common/Server/Utils/Telemetry/NotificationDeliveryMetrics";

const SENSITIVE_MESSAGE_PLACEHOLDER: string =
  "This message is sensitive and is not logged";

export const TELEGRAM_API_TIMEOUT_MS: number = 30_000;

export function redactTelegramBotToken(
  text: string,
  botToken?: string | undefined,
): string {
  return redactTelegramSecrets(text, [botToken]);
}

export function redactTelegramSecrets(
  text: string,
  secrets: Array<string | undefined>,
): string {
  if (!text) {
    return text;
  }

  let redacted: string = redactLogString(text);

  for (const secret of secrets) {
    if (!secret) {
      continue;
    }

    redacted = redacted.split(secret).join(REDACTED);

    const encodedSecret: string = encodeURIComponent(secret);
    if (encodedSecret && encodedSecret !== secret) {
      redacted = redacted.split(encodedSecret).join(REDACTED);
    }
  }

  return redacted;
}

export interface TelegramBotIdentity {
  id: number;
  username: string;
  firstName: string;
}

export interface TelegramWebhookInfo {
  url: string;
  hasCustomCertificate: boolean;
  pendingUpdateCount: number;
  lastErrorDate?: number | undefined;
  lastErrorMessage?: string | undefined;
}

export function validateTelegramWebhookUrl(rawUrl: string): string {
  const trimmed: string = rawUrl.trim();

  if (!trimmed) {
    throw new BadDataException("Webhook URL is required.");
  }

  let parsed: globalThis.URL;

  try {
    parsed = new globalThis.URL(trimmed);
  } catch {
    throw new BadDataException(
      "Webhook URL must be a valid HTTPS address (for example, https://status.example.com/api/notification/telegram/webhook).",
    );
  }

  if (parsed.protocol !== "https:") {
    throw new BadDataException(
      "Telegram webhooks require an HTTPS URL. Turn on Poll Telegram for Messages instead, or configure HTTPS for your OneUptime server.",
    );
  }

  if (parsed.username || parsed.password) {
    throw new BadDataException(
      "Webhook URL must not include embedded credentials.",
    );
  }

  if (!parsed.hostname) {
    throw new BadDataException("Webhook URL must include a hostname.");
  }

  return parsed.toString();
}

export interface TelegramSendOptions {
  projectId?: ObjectID | undefined;
  isSensitive?: boolean | undefined;
  userOnCallLogTimelineId?: ObjectID | undefined;
  incidentId?: ObjectID | undefined;
  alertId?: ObjectID | undefined;
  monitorId?: ObjectID | undefined;
  scheduledMaintenanceId?: ObjectID | undefined;
  statusPageId?: ObjectID | undefined;
  statusPageAnnouncementId?: ObjectID | undefined;
  userId?: ObjectID | undefined;
  onCallPolicyId?: ObjectID | undefined;
  onCallPolicyEscalationRuleId?: ObjectID | undefined;
  onCallDutyPolicyExecutionLogTimelineId?: ObjectID | undefined;
  onCallScheduleId?: ObjectID | undefined;
  teamId?: ObjectID | undefined;
}

export default class TelegramService {
  @CaptureSpan()
  public static async sendTelegram(
    message: TelegramMessage,
    options: TelegramSendOptions = {},
  ): Promise<void> {
    // How it went, for the platform's operator (NotificationDeliveryMetrics).
    await NotificationDeliveryMetrics.measureDispatch(
      {
        channel: NotificationDeliveryChannel.Telegram,
        provider: NotificationDeliveryProvider.TelegramBotApi,
        isOnCallPage: Boolean(options.userOnCallLogTimelineId),
        // How many projects a failure affects (NotificationDeliveryLedger).
        projectId: options.projectId,
      },
      (dispatch: NotificationDispatch): Promise<void> => {
        return this.sendTelegramMessage(message, options, dispatch);
      },
    );
  }

  private static async sendTelegramMessage(
    message: TelegramMessage,
    options: TelegramSendOptions,
    dispatch: NotificationDispatch,
  ): Promise<void> {
    let sendError: Error | null = null;
    let botTokenForRedaction: string | undefined = undefined;
    let hasReachedProvider: boolean = false;
    // Set once Telegram took it: it went out, whatever fails after (#12947).
    let isTakenByProvider: boolean = false;
    // Whose the Bot API's refusal is, by its status (#12941): the server's unless it said.
    let failureScope: ServerSendingFailureScope =
      ServerSendingFailureScope.Server;
    const telegramLog: TelegramLog = new TelegramLog();

    try {
      if (!message.to) {
        throw new BadDataException("Telegram chat id is required");
      }

      if (!message.body) {
        throw new BadDataException("Telegram message body is required");
      }

      const isSensitiveMessage: boolean = Boolean(options.isSensitive);
      const messageSummary: string = isSensitiveMessage
        ? SENSITIVE_MESSAGE_PLACEHOLDER
        : message.body;

      telegramLog.toChatId = message.to;
      telegramLog.messageText = messageSummary;
      telegramLog.telegramCostInUSDCents = 0;

      if (options.projectId) {
        telegramLog.projectId = options.projectId;
      }

      if (options.incidentId) {
        telegramLog.incidentId = options.incidentId;
      }

      if (options.alertId) {
        telegramLog.alertId = options.alertId;
      }

      if (options.monitorId) {
        telegramLog.monitorId = options.monitorId;
      }

      if (options.scheduledMaintenanceId) {
        telegramLog.scheduledMaintenanceId = options.scheduledMaintenanceId;
      }

      if (options.statusPageId) {
        telegramLog.statusPageId = options.statusPageId;
      }

      if (options.statusPageAnnouncementId) {
        telegramLog.statusPageAnnouncementId = options.statusPageAnnouncementId;
      }

      if (options.userId) {
        telegramLog.userId = options.userId;
      }

      if (options.teamId) {
        telegramLog.teamId = options.teamId;
      }

      if (options.onCallPolicyId) {
        telegramLog.onCallDutyPolicyId = options.onCallPolicyId;
      }

      if (options.onCallPolicyEscalationRuleId) {
        telegramLog.onCallDutyPolicyEscalationRuleId =
          options.onCallPolicyEscalationRuleId;
      }

      if (options.onCallScheduleId) {
        telegramLog.onCallDutyPolicyScheduleId = options.onCallScheduleId;
      }

      const shouldChargeForMessage: boolean = IsBillingEnabled;

      // What it costs, in whole cents.
      const messageCostInUSDCents: number = shouldChargeForMessage
        ? MessagingBalance.getCostInUSDCents({
            costPerPartInUSDCents: TelegramTextDefaultCostInCents,
          })
        : 0;

      let project: Project | null = null;

      if (options.projectId) {
        project = await ProjectService.findOneById({
          id: options.projectId,
          select: {
            smsOrCallCurrentBalanceInUSDCents: true,
            enableTelegramNotifications: true,
            lowCallAndSMSBalanceNotificationSentToOwners: true,
            name: true,
            notEnabledSmsOrCallNotificationSentToOwners: true,
          },
          props: {
            isRoot: true,
          },
        });

        if (!project) {
          telegramLog.status = TelegramStatus.Error;
          telegramLog.statusMessage = `Project ${options.projectId.toString()} not found.`;
          logger.error(telegramLog.statusMessage);
          await TelegramLogService.create({
            data: telegramLog,
            props: {
              isRoot: true,
            },
          });
          await UserOnCallLogTimelineService.markNotSent({
            userOnCallLogTimelineId: options.userOnCallLogTimelineId,
            reason: telegramLog.statusMessage!,
          });
          dispatch.markNotSent();
          return;
        }

        if (!project.enableTelegramNotifications) {
          telegramLog.status = TelegramStatus.Error;
          telegramLog.statusMessage = getProjectNotificationChannelOffMessage(
            ProjectNotificationChannel.Telegram,
          );

          // The project owner disabled this channel; refusal is expected.
          logger.error(telegramLog.statusMessage, EXTERNAL_FAULT);
          await TelegramLogService.create({
            data: telegramLog,
            props: {
              isRoot: true,
            },
          });

          if (!project.notEnabledSmsOrCallNotificationSentToOwners) {
            await ProjectService.updateOneById({
              id: project.id!,
              data: {
                notEnabledSmsOrCallNotificationSentToOwners: true,
              },
              props: {
                isRoot: true,
              },
            });

            /*
             * Deliberately omit the destination chat and message body. Alert
             * payloads can contain incident secrets, and owner-notification
             * email is a different delivery channel with different readers.
             */
            await ProjectService.sendEmailToProjectOwners(
              project.id!,
              `Telegram notifications not enabled for ${project.name || ""}`,
              `A Telegram notification was not sent. ${ProjectNotificationChannelOwnerNotice.getHtml(
                {
                  channel: ProjectNotificationChannel.Telegram,
                  projectId: project.id!,
                },
              )}`,
            );
          }

          await UserOnCallLogTimelineService.markNotSent({
            userOnCallLogTimelineId: options.userOnCallLogTimelineId,
            reason: telegramLog.statusMessage!,
          });
          dispatch.markNotSent();
          return;
        }

        if (shouldChargeForMessage && messageCostInUSDCents > 0) {
          let updatedBalance: number =
            project.smsOrCallCurrentBalanceInUSDCents || 0;

          try {
            updatedBalance = await NotificationService.rechargeIfBalanceIsLow(
              project.id!,
            );
          } catch (err) {
            logger.error(err);
          }

          project.smsOrCallCurrentBalanceInUSDCents = updatedBalance;

          /*
           * Nothing left, or less than this message costs. The log (which
           * the project's members read, as they read a person's on-call
           * timeline) says who can add balance and where; the owners, who
           * may, are told to, with a link - once, until the balance is
           * topped up again (Utils/Project/ProjectBalance).
           */
          const balanceInUSDCents: number =
            project.smsOrCallCurrentBalanceInUSDCents || 0;

          const shortfall: {
            channel: ProjectNotificationChannel;
            balanceInUSDCents: number;
            costInUSDCents: number;
          } = {
            channel: ProjectNotificationChannel.Telegram,
            balanceInUSDCents: balanceInUSDCents,
            costInUSDCents: messageCostInUSDCents,
          };

          if (!balanceInUSDCents || balanceInUSDCents < messageCostInUSDCents) {
            telegramLog.status = TelegramStatus.LowBalance;
            telegramLog.statusMessage =
              getProjectBalanceMessageNotSentReason(shortfall);
            logger.error(telegramLog.statusMessage);

            await TelegramLogService.create({
              data: telegramLog,
              props: {
                isRoot: true,
              },
            });

            // Once each time it runs out, whatever else finds it out too.
            if (
              await MessagingBalance.shouldTellOwnersBalanceIsLow({
                projectId: project.id!,
                alreadyTold:
                  project.lowCallAndSMSBalanceNotificationSentToOwners,
              })
            ) {
              /*
               * Like the email about Telegram being off, this leaves out the
               * chat and the message: alert payloads can carry incident
               * secrets, and the owners' email has other readers.
               */
              await ProjectService.sendEmailToProjectOwners(
                project.id!,
                `Low Telegram message balance for ${project.name || ""}`,
                `A Telegram notification was not sent. ${SafeHtml.escape(
                  getProjectBalanceShortfallSentence(shortfall),
                )} ${ProjectBalanceOwnerNotice.getHtml({
                  balance: ProjectBalanceType.SmsOrCall,
                  projectId: project.id!,
                })}`,
              );
            }
            await UserOnCallLogTimelineService.markNotSent({
              userOnCallLogTimelineId: options.userOnCallLogTimelineId,
              reason: telegramLog.statusMessage!,
            });
            dispatch.markNotSent();
            return;
          }
        }
      }

      const config: TelegramConfig = await getTelegramConfig();
      botTokenForRedaction = config.botToken;

      if (config.botUsername) {
        telegramLog.fromBotUsername = config.botUsername;
      }

      /*
       * Telegram refuses a message of more than 4,096 characters, and the
       * notification is lost: a longer one is cut to fit, with a note that
       * the rest is in OneUptime (fitTelegramMessage).
       */
      const fitted: TelegramMessageText = fitTelegramMessage(
        message.body,
        message.parseMode,
      );

      const payload: JSONObject = {
        chat_id: message.to,
        text: fitted.text,
      };

      if (fitted.parseMode) {
        payload["parse_mode"] = fitted.parseMode;
      }

      if (message.disableWebPagePreview !== undefined) {
        payload["disable_web_page_preview"] = message.disableWebPagePreview;
      }

      const url: URL = new URL(
        Protocol.HTTPS,
        "api.telegram.org",
        new Route(`/bot${config.botToken}/sendMessage`),
      );

      hasReachedProvider = true;

      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.post<JSONObject>({
          url,
          data: payload,
          headers: {
            "Content-Type": "application/json",
          },
          options: {
            // Sent again only when it never reached Telegram (#12947).
            ...getNeverReachedRetryOptions(),
            timeout: TELEGRAM_API_TIMEOUT_MS,
            onRequestComplete: (outcome: RequestOutcome): void => {
              telegramLog.attempts = outcome.attempts;
            },
          },
        });

      if (response instanceof HTTPErrorResponse) {
        const description: string | undefined =
          (response.data?.["description"] as string | undefined) ||
          (
            response.jsonData as
              | { description?: string | undefined }
              | undefined
          )?.description;
        const safeDescription: string = redactTelegramBotToken(
          description || "Failed to send Telegram message.",
          botTokenForRedaction,
        );

        logger.error(
          `Failed to send Telegram message (HTTP ${response.statusCode}): ${safeDescription}`,
        );

        failureScope = TelegramSendFailure.getScope({
          statusCode: response.statusCode,
          description: description,
        });

        // Why, as OneUptime Health > Delivery counts it: the Bot API's status (#12948).
        dispatch.setFailureReason(
          NotificationDeliveryReason.of(
            NotificationDeliveryReasonSource.Telegram,
            response.statusCode,
          ),
        );

        throw new BadDataException(safeDescription);
      }

      const responseData: JSONObject = (response.jsonData || {}) as JSONObject;

      if (responseData["ok"] === false) {
        const description: string = redactTelegramBotToken(
          (responseData["description"] as string) || "Telegram API Error.",
          botTokenForRedaction,
        );

        failureScope = TelegramSendFailure.getScope({
          statusCode: responseData["error_code"] as number | undefined,
          description: description,
        });

        dispatch.setFailureReason(
          NotificationDeliveryReason.of(
            NotificationDeliveryReasonSource.Telegram,
            responseData["error_code"],
          ),
        );

        throw new BadDataException(description);
      }

      const result: JSONObject | undefined =
        (responseData["result"] as JSONObject | undefined) || undefined;
      const telegramMessageId: string | undefined =
        result && result["message_id"] !== undefined
          ? String(result["message_id"])
          : undefined;

      if (telegramMessageId) {
        telegramLog.telegramMessageId = telegramMessageId;
      }

      dispatch.markSucceeded();
      await ServerSendingOutcomes.recordSucceeded(
        ServerExtendedSendingChannel.Telegram,
      );

      telegramLog.status = TelegramStatus.Sent;
      telegramLog.statusMessage = telegramMessageId
        ? getMessageIdStatusMessage(telegramMessageId)
        : TELEGRAM_MESSAGE_SENT_MESSAGE;
      isTakenByProvider = true;

      if (shouldChargeForMessage && project && messageCostInUSDCents > 0) {
        telegramLog.telegramCostInUSDCents = messageCostInUSDCents;

        // Paid in one statement, from whatever the balance is now.
        await MessagingBalance.payForSentMessage({
          projectId: project.id!,
          channel: ProjectNotificationChannel.Telegram,
          costInUSDCents: messageCostInUSDCents,
        });
      }
    } catch (error: unknown) {
      if (isTakenByProvider) {
        /*
         * Telegram took the message: it went out (#12947). What failed
         * after leaves it sent, at its cost - a message said not sent
         * might be sent again - and is the server's own, for its log.
         */
        logger.error(
          "Telegram message went out; something failed after Telegram took it.",
        );
        logger.error(
          redactTelegramBotToken(
            error instanceof Error && error.message
              ? error.message
              : `${error as string}`,
            botTokenForRedaction,
          ),
        );
      } else {
        telegramLog.telegramCostInUSDCents = 0;
        telegramLog.status = TelegramStatus.Error;
        const rawErrorMessage: string =
          error instanceof Error && error.message
            ? error.message
            : `${error as string}`;
        const safeErrorMessage: string = redactTelegramBotToken(
          rawErrorMessage,
          botTokenForRedaction,
        );
        const safeStack: string | undefined =
          error instanceof Error && error.stack
            ? redactTelegramBotToken(error.stack, botTokenForRedaction)
            : undefined;

        /*
         * Never pass raw Axios error objects to logger.error — their config/request
         * fields include the full Telegram Bot API URL containing config.botToken.
         */
        logger.error(`Failed to send Telegram message: ${safeErrorMessage}`);
        if (safeStack) {
          logger.error(safeStack);
        }

        telegramLog.statusMessage = safeErrorMessage;

        /*
         * A chat that blocked the bot, or that it cannot find, is that
         * chat's: kept with it, and never says the server's Telegram fails
         * (#12941).
         */
        if (hasReachedProvider) {
          await ServerSendingOutcomes.recordFailed(
            ServerExtendedSendingChannel.Telegram,
            safeErrorMessage,
            {
              scope: failureScope,
              recipient:
                failureScope === ServerSendingFailureScope.Recipient
                  ? message.to
                  : undefined,
            },
          );
        }

        const hasHttpClientFields: boolean =
          Boolean(error) &&
          typeof error === "object" &&
          ("config" in (error as Record<string, unknown>) ||
            "request" in (error as Record<string, unknown>) ||
            "response" in (error as Record<string, unknown>));

        if (
          error instanceof Error &&
          !hasHttpClientFields &&
          safeErrorMessage === error.message &&
          (!error.stack || safeStack === error.stack)
        ) {
          sendError = error;
        } else {
          const sanitizedError: Error = new Error(safeErrorMessage);
          if (safeStack) {
            sanitizedError.stack = safeStack;
          }
          sendError = sanitizedError;
        }
      }
    }

    if (options.projectId) {
      await TelegramLogService.create({
        data: telegramLog,
        props: {
          isRoot: true,
        },
      });
    }

    /*
     * Written only while the page's timeline entry still says Sending
     * (OnCallNotificationStatus): the person may have acknowledged the page,
     * or escalated it, meanwhile - from another of its messages.
     */
    if (options.userOnCallLogTimelineId) {
      const isSent: boolean = [
        TelegramStatus.Success,
        TelegramStatus.Sent,
        TelegramStatus.Delivered,
        TelegramStatus.Read,
      ].includes(telegramLog.status || TelegramStatus.Error);

      await recordSendResult({
        userOnCallLogTimelineId: options.userOnCallLogTimelineId,
        isSent: isSent,
        statusMessage:
          telegramLog.statusMessage ||
          (isSent
            ? TELEGRAM_MESSAGE_SENT_MESSAGE
            : "Failed to send Telegram message."),
      });
    }

    if (sendError) {
      throw sendError;
    }
  }

  @CaptureSpan()
  public static async verifyBotToken(
    rawBotToken: string,
  ): Promise<TelegramBotIdentity> {
    const botToken: string = rawBotToken.trim();

    if (!isValidTelegramBotToken(botToken)) {
      throw new BadDataException(
        "That does not look like a Telegram bot token. Paste the token @BotFather gave you (digits, a colon, then letters and numbers).",
      );
    }

    const result: JSONObject = await this.callBotApi({
      botToken,
      method: "getMe",
      data: {},
      secretsToRedact: [botToken],
      unauthorizedMessage:
        "Telegram did not accept this bot token. Check that you copied the full token from @BotFather.",
    });

    const username: string =
      typeof result["username"] === "string" ? result["username"].trim() : "";

    if (!username) {
      throw new BadDataException(
        "Telegram did not return a username for this bot. Check the bot in @BotFather and try again.",
      );
    }

    const id: number = Number(result["id"]) || 0;
    const firstName: string =
      typeof result["first_name"] === "string"
        ? result["first_name"].trim()
        : username;

    return {
      id,
      username,
      firstName,
    };
  }

  @CaptureSpan()
  public static async registerWebhook(data: {
    botToken: string;
    webhookUrl: string;
    secretToken: string;
  }): Promise<void> {
    const botToken: string = data.botToken.trim();

    if (!isValidTelegramBotToken(botToken)) {
      throw new BadDataException(
        "The saved Telegram bot token is not valid. Update your bot token before registering a webhook.",
      );
    }

    const webhookUrl: string = validateTelegramWebhookUrl(data.webhookUrl);
    const secretToken: string = data.secretToken.trim();

    if (!isValidTelegramWebhookSecret(secretToken)) {
      throw new BadDataException(
        "Telegram webhook secret token must be 32-100 characters and contain only letters, numbers, underscores, or hyphens.",
      );
    }

    await this.callBotApi({
      botToken,
      method: "setWebhook",
      data: {
        url: webhookUrl,
        secret_token: secretToken,
        allowed_updates: ["message"],
      },
      secretsToRedact: [botToken, secretToken],
      unauthorizedMessage:
        "Telegram did not accept the saved bot token. Update your bot token and try registering the webhook again.",
    });
  }

  @CaptureSpan()
  public static async deleteWebhook(rawBotToken: string): Promise<void> {
    const botToken: string = rawBotToken.trim();

    if (!isValidTelegramBotToken(botToken)) {
      throw new BadDataException(
        "The saved Telegram bot token is not valid. Check your bot token and try again.",
      );
    }

    await this.callBotApi({
      botToken,
      method: "deleteWebhook",
      data: {
        drop_pending_updates: false,
      },
      secretsToRedact: [botToken],
      unauthorizedMessage:
        "Telegram did not accept the saved bot token. Check your bot token and try again.",
    });
  }

  @CaptureSpan()
  public static async getWebhookInfo(
    rawBotToken: string,
  ): Promise<TelegramWebhookInfo> {
    const botToken: string = rawBotToken.trim();

    if (!isValidTelegramBotToken(botToken)) {
      throw new BadDataException(
        "The saved Telegram bot token is not valid. Check your bot token and try again.",
      );
    }

    const result: JSONObject = await this.callBotApi({
      botToken,
      method: "getWebhookInfo",
      data: {},
      secretsToRedact: [botToken],
      unauthorizedMessage:
        "Telegram did not accept the saved bot token. Check your bot token and try again.",
    });

    const url: string =
      typeof result["url"] === "string" ? result["url"].trim() : "";
    const hasCustomCertificate: boolean = Boolean(
      result["has_custom_certificate"],
    );
    const pendingUpdateCount: number =
      typeof result["pending_update_count"] === "number" &&
      Number.isFinite(result["pending_update_count"])
        ? result["pending_update_count"]
        : 0;
    const lastErrorDate: number | undefined =
      typeof result["last_error_date"] === "number" &&
      Number.isFinite(result["last_error_date"])
        ? result["last_error_date"]
        : undefined;
    const rawLastErrorMessage: string | undefined =
      typeof result["last_error_message"] === "string" &&
      result["last_error_message"].trim()
        ? redactTelegramSecrets(result["last_error_message"].trim(), [botToken])
        : undefined;

    return {
      url,
      hasCustomCertificate,
      pendingUpdateCount,
      lastErrorDate,
      lastErrorMessage: rawLastErrorMessage,
    };
  }

  private static async callBotApi(data: {
    botToken: string;
    method: string;
    data: JSONObject;
    secretsToRedact: Array<string | undefined>;
    unauthorizedMessage: string;
  }): Promise<JSONObject> {
    const url: URL = new URL(
      Protocol.HTTPS,
      "api.telegram.org",
      new Route(`/bot${data.botToken}/${data.method}`),
    );

    let response: HTTPResponse<JSONObject> | HTTPErrorResponse;

    try {
      response = await API.post<JSONObject>({
        url,
        data: data.data,
        headers: {
          "Content-Type": "application/json",
        },
        options: {
          timeout: TELEGRAM_API_TIMEOUT_MS,
        },
      });
    } catch (err: unknown) {
      const rawMessage: string =
        err instanceof Error && err.message ? err.message : String(err || "");
      const safeMessage: string = redactTelegramSecrets(
        rawMessage,
        data.secretsToRedact,
      );

      logger.error(
        `Telegram Bot API ${data.method} request failed: ${safeMessage}`,
      );
      throw new BadDataException(
        "Could not reach Telegram. Check that this server can connect to api.telegram.org over HTTPS and try again.",
      );
    }

    if (response instanceof HTTPErrorResponse) {
      if (response.statusCode === 401 || response.statusCode === 404) {
        throw new BadDataException(data.unauthorizedMessage);
      }

      const description: string | undefined =
        (response.data?.["description"] as string | undefined) ||
        (response.jsonData as { description?: string | undefined } | undefined)
          ?.description;
      const safeDescription: string = redactTelegramSecrets(
        description || "Telegram rejected the request.",
        data.secretsToRedact,
      );

      logger.error(
        `Telegram Bot API ${data.method} returned HTTP ${response.statusCode}: ${safeDescription}`,
      );
      throw new BadDataException(
        safeDescription.endsWith(".") ? safeDescription : `${safeDescription}.`,
      );
    }

    const responseData: JSONObject = (response.jsonData ||
      response.data ||
      {}) as JSONObject;

    if (responseData["ok"] === false) {
      const safeDescription: string = redactTelegramSecrets(
        (responseData["description"] as string) ||
          "Telegram rejected the request.",
        data.secretsToRedact,
      );
      throw new BadDataException(
        safeDescription.endsWith(".") ? safeDescription : `${safeDescription}.`,
      );
    }

    const result: unknown = responseData["result"];
    if (result && typeof result === "object" && !Array.isArray(result)) {
      return result as JSONObject;
    }

    return {};
  }
}
