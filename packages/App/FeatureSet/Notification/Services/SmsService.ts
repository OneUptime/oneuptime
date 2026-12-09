import { getMessageIdStatusMessage } from "Common/Types/OnCallDutyPolicy/OnCallSentLine";
import CaptureSpan from "Common/Server/Utils/Telemetry/CaptureSpan";
import {
  SMSDefaultCostInCents,
  SMSHighRiskCostInCents,
  getCallAndSmsGateway,
  getGlobalSmsProviderConfig,
  getTwilioConfig,
} from "../Config";
import { ensureDefaultCallAndSmsProvidersRegistered } from "../Providers/RegisterDefaultProviders";
import SmsProviderRegistry from "../Providers/SmsProviderRegistry";
import { ISmsProvider, SmsProviderSendResult } from "../Providers/ISmsProvider";
import { ResolvedCallAndSmsProviderConfig } from "Common/Types/CallAndSMS/CallAndSmsProviderConfig";
import { CallAndSmsProviderType } from "Common/Types/CallAndSMS/CallAndSmsProviderType";
import CallAndSmsGatewayService, {
  CallAndSmsGatewayResult,
} from "./CallAndSmsGatewayService";
import { CallAndSmsGateway } from "Common/Types/CallAndSMS/CallAndSmsProvider";
import {
  buildCallAndSmsGatewayMessagePayload,
  CallAndSmsGatewayEvent,
} from "Common/Types/CallAndSMS/CallAndSmsGatewayPayload";
import OneUptimeDate from "Common/Types/Date";
import CustomChannelActionToken from "Common/Server/Utils/OnCall/CustomChannelActionToken";
import { isHighRiskPhoneNumber } from "Common/Types/Call/CallRequest";
import TwilioConfig from "Common/Types/CallAndSMS/TwilioConfig";
import TwilioPhoneNumbers from "Common/Types/CallAndSMS/TwilioPhoneNumbers";
import BadDataException from "Common/Types/Exception/BadDataException";
import ObjectID from "Common/Types/ObjectID";
import Phone from "Common/Types/Phone";
import SafeHtml from "Common/Types/SafeHtml";
import SmsStatus from "Common/Types/SmsStatus";
import StatusPageSubscriberUnsubscribe from "Common/Types/StatusPage/StatusPageSubscriberUnsubscribe";
import Text from "Common/Types/Text";
import {
  fitTextToLength,
  MAX_SMS_LENGTH,
  TRUNCATED_TEXT_NOTE_PLAIN,
} from "Common/Utils/MessageFit";
import {
  Host,
  HttpProtocol,
  IsBillingEnabled,
} from "Common/Server/EnvironmentConfig";
import NotificationService from "Common/Server/Services/NotificationService";
import ProjectService from "Common/Server/Services/ProjectService";
import SmsLogService from "Common/Server/Services/SmsLogService";
import UserOnCallLogTimelineService from "Common/Server/Services/UserOnCallLogTimelineService";
import logger, { EXTERNAL_FAULT } from "Common/Server/Utils/Logger";
import ProjectNotificationChannelOwnerNotice from "Common/Server/Utils/ProjectNotificationChannelOwnerNotice";
import ProjectBalanceOwnerNotice from "Common/Server/Utils/ProjectBalanceOwnerNotice";
import MessagingBalance from "Common/Server/Utils/Billing/MessagingBalance";
import {
  getProjectNotificationChannelOffMessage,
  ProjectNotificationChannel,
} from "Common/Utils/Project/NotificationChannels";
import {
  getProjectBalanceMessageNotSentReason,
  getProjectBalanceShortfallSentence,
  ProjectBalanceType,
} from "Common/Utils/Project/ProjectBalance";
import NotificationDeliveryMetrics, {
  NotificationDeliveryChannel,
  NotificationDeliveryProvider,
  NotificationDispatch,
  NotificationProviderConfig,
} from "Common/Server/Utils/Telemetry/NotificationDeliveryMetrics";
import {
  getNoTwilioAccountMessage,
  TwilioMessageKind,
} from "Common/Utils/Project/TwilioAccount";
import TwilioSendError, { TwilioSendKind } from "../Utils/TwilioSendError";
import type { TwilioAcceptedSms } from "../Utils/ServerTestSmsDelivery";
import { TwilioSendFailureOutcome } from "Common/Types/CallAndSMS/TwilioSendFailure";
import NotificationDeliveryReason, {
  NotificationDeliveryReasonSource,
} from "Common/Types/NotificationDelivery/NotificationDeliveryReason";
import { withProviderConfig } from "../Utils/StatusCallbackProviderConfig";
import { withRetryOnServerError } from "../Utils/StatusCallbackRetry";
import { recordSendResult } from "Common/Server/Utils/OnCall/OnCallNotificationStatus";
import Project from "Common/Models/DatabaseModels/Project";
import ProjectSendingOutcomes from "Common/Server/Utils/ProjectSending/ProjectSendingOutcomes";
import SmsLog from "Common/Models/DatabaseModels/SmsLog";
import Twilio from "twilio";
import TwilioHttpClient from "../Utils/TwilioHttpClient";
import TwilioRequestTries from "../Utils/TwilioRequestTries";
import ProductBrandingText from "Common/Server/Utils/ProductBrandingText";
import ServerSendingOutcomes from "Common/Server/Utils/ServerSending/ServerSendingOutcomes";
import { ServerSendingChannel } from "Common/Types/ServerSending/ServerSendingStatus";
import { MessageInstance } from "twilio/lib/rest/api/v2010/account/message";
import { countSmsSegments } from "Common/Utils/Sms/SmsSegments";

export default class SmsService {
  @CaptureSpan()
  public static async sendSms(
    to: Phone,
    message: string,
    options: {
      projectId?: ObjectID | undefined; // project id for sms log
      customTwilioConfig?: TwilioConfig | undefined;
      customProviderConfig?: ResolvedCallAndSmsProviderConfig | undefined;
      isSensitive?: boolean; // if true, message will not be logged
      userOnCallLogTimelineId?: ObjectID | undefined;
      incidentId?: ObjectID | undefined;
      alertId?: ObjectID | undefined;
      monitorId?: ObjectID | undefined;
      scheduledMaintenanceId?: ObjectID | undefined;
      statusPageId?: ObjectID | undefined;
      statusPageAnnouncementId?: ObjectID | undefined;
      userId?: ObjectID | undefined;
      // On-call policy related fields
      onCallPolicyId?: ObjectID | undefined;
      onCallPolicyEscalationRuleId?: ObjectID | undefined;
      onCallDutyPolicyExecutionLogTimelineId?: ObjectID | undefined;
      onCallScheduleId?: ObjectID | undefined;
      teamId?: ObjectID | undefined;
      /*
       * Throw when the SMS is deliberately not sent - the project was not
       * found, has SMS notifications turned off, or has too little balance -
       * instead of returning as if it went out. The SMS log and the owners'
       * email are written either way. Status page subscriber sends that count
       * what they delivered pass it, so such an SMS counts as failed, not
       * sent; everyone else keeps the quiet return.
       */
      failIfNotSent?: boolean | undefined;
      /*
       * Told what Twilio took, once it took it (#12936): the message, the
       * number it went out from, and a way to read how it stands. The
       * server's test SMS waits on it for how the SMS ended
       * (ServerTestSmsDelivery): an SMS with no project has no log for a
       * status callback to write.
       */
      onAccepted?: ((accepted: TwilioAcceptedSms) => void) | undefined;
    },
  ): Promise<void> {
    // How it went, for the platform's operator (NotificationDeliveryMetrics).
    await NotificationDeliveryMetrics.measureDispatch(
      {
        channel: NotificationDeliveryChannel.SMS,
        isOnCallPage: Boolean(options.userOnCallLogTimelineId),
        // How many projects a failure affects (NotificationDeliveryLedger).
        projectId: options.projectId,
      },
      async (dispatch: NotificationDispatch): Promise<void> => {
        const notSentReason: string | null = await this.sendSmsInternal(
          to,
          // The installation's own name, when it goes by one.
          ProductBrandingText.brandText(message),
          options,
          dispatch,
        );

        /*
         * Deliberately not sent: the person's on-call timeline says so, and
         * why, instead of "Sending" for ever.
         */
        if (notSentReason !== null) {
          dispatch.markNotSent();

          await UserOnCallLogTimelineService.markNotSent({
            userOnCallLogTimelineId: options.userOnCallLogTimelineId,
            reason: notSentReason,
          });
        }

        if (notSentReason !== null && options.failIfNotSent) {
          // The tenant's settings or balance, not a defect: a user error.
          throw new BadDataException(
            `SMS not sent: ${notSentReason}`,
          ).asUserError();
        }
      },
    );
  }

  private static async sendSmsInternal(
    to: Phone,
    message: string,
    options: {
      projectId?: ObjectID | undefined; // project id for sms log
      customTwilioConfig?: TwilioConfig | undefined;
      customProviderConfig?: ResolvedCallAndSmsProviderConfig | undefined;
      isSensitive?: boolean; // if true, message will not be logged
      userOnCallLogTimelineId?: ObjectID | undefined;
      incidentId?: ObjectID | undefined;
      alertId?: ObjectID | undefined;
      monitorId?: ObjectID | undefined;
      scheduledMaintenanceId?: ObjectID | undefined;
      statusPageId?: ObjectID | undefined;
      statusPageAnnouncementId?: ObjectID | undefined;
      userId?: ObjectID | undefined;
      // On-call policy related fields
      onCallPolicyId?: ObjectID | undefined;
      onCallPolicyEscalationRuleId?: ObjectID | undefined;
      onCallDutyPolicyExecutionLogTimelineId?: ObjectID | undefined;
      onCallScheduleId?: ObjectID | undefined;
      teamId?: ObjectID | undefined;
      failIfNotSent?: boolean | undefined;
      onAccepted?: ((accepted: TwilioAcceptedSms) => void) | undefined;
    },
    dispatch: NotificationDispatch,
  ): Promise<string | null> {
    /*
     * Returns why the SMS was deliberately not sent (the project was not
     * found, has SMS turned off, or has too little balance), after logging
     * it; null when it was handed to Twilio. A failure to send throws. The
     * on-call timeline row of an SMS not sent is updated by sendSms, from
     * the reason this returns. `dispatch` is told what it goes out through,
     * and that it went.
     */
    let smsError: Error | null = null;
    const smsLog: SmsLog = new SmsLog();
    /*
     * Set once the log row is persisted (before send) so the async delivery-status
     * callback has a row to update, and so the final state below is an update, not an insert.
     */
    let smsLogId: ObjectID | null = null;
    /*
     * Set when the installation's own gateway refused the SMS or was not
     * reached: the log's error code is then the gateway's HTTP status, when
     * it answered, and never the code of the exception that reports it.
     */
    let isGatewayFailure: boolean = false;
    /*
     * Whether it goes out through the server's own gateway or Twilio
     * account, and whether it was handed to one: how that went is the
     * server's to know (ServerSendingStatus). A project's own account, and
     * an SMS the project's balance or switch held back, are not.
     */
    let isServersOwnSms: boolean = false;
    let hasReachedProvider: boolean = false;
    /*
     * Set once the gateway or Twilio took the SMS: it went out, whatever
     * fails after, and its log says so (#12947).
     */
    let isTakenByProvider: boolean = false;
    // The requests made to Twilio for it, for its log (#12947).
    const twilioTries: TwilioRequestTries = new TwilioRequestTries();

    try {
      message = Text.trimLines(message);

      /*
       * Twilio refuses an SMS body of more than 1,600 characters (error
       * 21617), and the message is lost: a longer one - a template that
       * placed a description - is cut to fit, and ends with a note, in
       * characters every SMS encoding has, that the rest is in OneUptime.
       */
      message = fitTextToLength(
        message,
        MAX_SMS_LENGTH,
        TRUNCATED_TEXT_NOTE_PLAIN,
      );

      /*
       * The parts the SMS goes out in, as Twilio counts and bills them
       * (SmsSegments): 160 characters of GSM-7 in one part and 153 in each
       * of several, but 70 and 67 for a text in UCS-2 - Russian, Japanese,
       * Persian, a page's text in a language of its own script - and an
       * extension character such as { or [ taking two places. Counted as
       * 160 characters a part whatever the text, a two-part Japanese page
       * was paid as one.
       */
      const smsSegments: number = countSmsSegments(message).segments;

      /*
       * The config the caller handed over - the project's default, or a
       * status page's - when it sends SMS. One used for calls only sends
       * none (TwilioPhoneNumbers.canSend, Types/CallAndSMS/TwilioConfigUse):
       * this SMS then goes as it would without it, through the server's own
       * account, and is paid for as such.
       */
      ensureDefaultCallAndSmsProvidersRegistered();

      const customNonTwilioProvider:
        | ResolvedCallAndSmsProviderConfig
        | undefined =
        options.customProviderConfig &&
        options.customProviderConfig.providerType !==
          CallAndSmsProviderType.Twilio
          ? options.customProviderConfig
          : undefined;

      const resolvedCustomTwilioInput: TwilioConfig | undefined =
        options.customProviderConfig?.providerType ===
        CallAndSmsProviderType.Twilio
          ? options.customProviderConfig.twilioConfig
          : options.customTwilioConfig;

      const customTwilioConfig: TwilioConfig | undefined =
        !customNonTwilioProvider &&
        TwilioPhoneNumbers.canSend(
          resolvedCustomTwilioInput,
          TwilioMessageKind.SMS,
        )
          ? resolvedCustomTwilioInput
          : undefined;

      const hasProjectConfig: boolean = Boolean(
        customNonTwilioProvider || customTwilioConfig,
      );

      isServersOwnSms = !hasProjectConfig;

      const shouldChargeForSMS: boolean = IsBillingEnabled && !hasProjectConfig;

      // What it costs, in whole cents: every segment is charged.
      const smsCostInUSDCents: number = shouldChargeForSMS
        ? MessagingBalance.getCostInUSDCents({
            costPerPartInUSDCents: isHighRiskPhoneNumber(to)
              ? SMSHighRiskCostInCents
              : SMSDefaultCostInCents,
            parts: smsSegments,
          })
        : 0;

      smsLog.toNumber = to;

      /*
       * The copy of the message that is kept: the SMS log, and the owners'
       * email when it cannot be sent. Status page subscriber messages carry
       * the subscriber's unsubscribe link, whose token lets its holder cancel
       * the subscription without signing in - and the SMS log is readable by
       * project members who may not touch subscribers (Viewer, Read SMS Log).
       * So the token is kept out of every copy; only Twilio gets the message
       * as written.
       */
      const loggedMessage: string =
        StatusPageSubscriberUnsubscribe.redactCredentials(message);

      smsLog.smsText =
        options && options.isSensitive
          ? "This message is sensitive and is not logged"
          : loggedMessage;

      /*
       * The same copy as it goes into the owners' email - a sensitive one
       * (a verification code) stays out of it, as it stays out of the log -
       * whose message is placed as HTML: the text is plain - incident
       * titles, resource names, custom field values - so any markup in it is
       * shown, not rendered.
       */
      const loggedMessageHtml: string = SafeHtml.escape(smsLog.smsText);
      smsLog.smsCostInUSDCents = 0;

      if (options.projectId) {
        smsLog.projectId = options.projectId;
      }

      if (options.incidentId) {
        smsLog.incidentId = options.incidentId;
      }

      if (options.alertId) {
        smsLog.alertId = options.alertId;
      }

      if (options.monitorId) {
        smsLog.monitorId = options.monitorId;
      }

      if (options.scheduledMaintenanceId) {
        smsLog.scheduledMaintenanceId = options.scheduledMaintenanceId;
      }

      if (options.statusPageId) {
        smsLog.statusPageId = options.statusPageId;
      }

      if (options.statusPageAnnouncementId) {
        smsLog.statusPageAnnouncementId = options.statusPageAnnouncementId;
      }

      if (options.userId) {
        smsLog.userId = options.userId;
      }

      if (options.teamId) {
        smsLog.teamId = options.teamId;
      }

      // Set OnCall-related fields
      if (options.onCallPolicyId) {
        smsLog.onCallDutyPolicyId = options.onCallPolicyId;
      }

      if (options.onCallPolicyEscalationRuleId) {
        smsLog.onCallDutyPolicyEscalationRuleId =
          options.onCallPolicyEscalationRuleId;
      }

      if (options.onCallScheduleId) {
        smsLog.onCallDutyPolicyScheduleId = options.onCallScheduleId;
      }

      /*
       * Link the SMS to the on-call timeline entry so the delivery outcome can be
       * reflected back onto the on-call log via the status callback.
       */
      if (options.userOnCallLogTimelineId) {
        smsLog.userOnCallLogTimelineId = options.userOnCallLogTimelineId;
      }

      /*
       * What the SMS goes out through: the config the caller handed over;
       * else, when the server sends its SMS and calls through its own
       * gateway (CallAndSmsProvider), that gateway; else the server's own
       * Twilio account. A server that sends through its gateway sends
       * nothing through Twilio.
       */
      const globalNonTwilioProvider: ResolvedCallAndSmsProviderConfig | null =
        hasProjectConfig ? null : await getGlobalSmsProviderConfig();

      const activeNonTwilioProvider:
        | ResolvedCallAndSmsProviderConfig
        | undefined =
        customNonTwilioProvider &&
        customNonTwilioProvider.providerType !== CallAndSmsProviderType.Gateway
          ? customNonTwilioProvider
          : globalNonTwilioProvider &&
              globalNonTwilioProvider.providerType !==
                CallAndSmsProviderType.Gateway
            ? globalNonTwilioProvider
            : undefined;

      const gateway: CallAndSmsGateway | null = activeNonTwilioProvider
        ? null
        : customNonTwilioProvider?.providerType ===
              CallAndSmsProviderType.Gateway && customNonTwilioProvider.gateway
          ? customNonTwilioProvider.gateway
          : hasProjectConfig
            ? null
            : globalNonTwilioProvider?.providerType ===
                  CallAndSmsProviderType.Gateway &&
                globalNonTwilioProvider.gateway
              ? globalNonTwilioProvider.gateway
              : await getCallAndSmsGateway();

      const twilioConfig: TwilioConfig | null =
        activeNonTwilioProvider || gateway
          ? null
          : customTwilioConfig ||
            (await getTwilioConfig(TwilioMessageKind.SMS));

      if (activeNonTwilioProvider) {
        smsLog.providerType = activeNonTwilioProvider.providerType;
        dispatch.setProvider(
          NotificationDeliveryMetrics.getCallAndSmsProvider(
            activeNonTwilioProvider.providerType,
          ),
          customNonTwilioProvider
            ? NotificationProviderConfig.Project
            : NotificationProviderConfig.Global,
        );
      } else if (gateway) {
        smsLog.providerType = CallAndSmsProviderType.Gateway;
        dispatch.setProvider(
          NotificationDeliveryProvider.SmsAndCallGateway,
          customNonTwilioProvider
            ? NotificationProviderConfig.Project
            : NotificationProviderConfig.Global,
        );
      } else if (twilioConfig) {
        smsLog.providerType = CallAndSmsProviderType.Twilio;
        dispatch.setProvider(
          NotificationDeliveryProvider.Twilio,
          customTwilioConfig
            ? NotificationProviderConfig.Project
            : NotificationProviderConfig.Global,
        );
      }

      if (!activeNonTwilioProvider && !gateway && !twilioConfig) {
        /*
         * Nobody has filled in Twilio credentials in Global Settings (or the
         * caller passed a project-level config that is empty, or one used
         * for calls only). Failing to send is the correct behaviour, not a
         * defect, so do not open an Issue. The log, and anyone waiting on
         * this SMS, are told what is missing and who can add it - and, when
         * the project's own config is used for calls only, that it is
         * (Utils/Project/TwilioAccount) - not "Twilio Config not found".
         * A status page's SMS was handed the page's own config, not the
         * project's default.
         */
        throw new BadDataException(
          getNoTwilioAccountMessage(TwilioMessageKind.SMS, {
            projectConfigUse: options.customTwilioConfig?.use,
            isStatusPageConfig: Boolean(options.statusPageId),
          }),
        ).asUserError();
      }

      // Through the outbound proxy, as every request of the server (#10721), pooled per credential pair.
      const client: Twilio.Twilio | null = twilioConfig
        ? TwilioHttpClient.getOrCreateClient({
            accountSid: twilioConfig.accountSid,
            authToken: twilioConfig.authToken,
            isMocked:
              typeof (Twilio as unknown as { mock?: unknown }).mock ===
              "object",
            createClient: (): Twilio.Twilio => {
              return Twilio(twilioConfig.accountSid, twilioConfig.authToken, {
                httpClient: TwilioHttpClient.create(),
              });
            },
          })
        : null;

      /*
       * One of the numbers the config sends SMS from: its SMS numbers when
       * it has them, never a number it keeps for calls only
       * (TwilioPhoneNumbers). A gateway sends from whatever number it
       * sends from, which OneUptime is not told.
       */
      const fromNumber: Phone | null = twilioConfig
        ? TwilioPhoneNumbers.pickSenderNumber({
            config: twilioConfig,
            kind: TwilioMessageKind.SMS,
            to: to,
          })
        : null;

      if (fromNumber) {
        smsLog.fromNumber = fromNumber;
      }

      let project: Project | null = null;

      // make sure project has enough balance.

      if (options.projectId) {
        project = await ProjectService.findOneById({
          id: options.projectId,
          select: {
            smsOrCallCurrentBalanceInUSDCents: true,
            enableSmsNotifications: true,
            lowCallAndSMSBalanceNotificationSentToOwners: true,
            name: true,
            notEnabledSmsOrCallNotificationSentToOwners: true,
          },
          props: {
            isRoot: true,
          },
        });

        if (!project) {
          smsLog.status = SmsStatus.Error;
          smsLog.statusMessage = `Project ${options.projectId.toString()} not found.`;
          logger.error(smsLog.statusMessage);
          await SmsLogService.create({
            data: smsLog,
            props: {
              isRoot: true,
            },
          });
          return smsLog.statusMessage!;
        }

        if (!project.enableSmsNotifications) {
          smsLog.status = SmsStatus.Error;
          smsLog.statusMessage = getProjectNotificationChannelOffMessage(
            ProjectNotificationChannel.SMS,
          );
          // The project turned SMS off. Refusing to send is the setting working.
          logger.error(smsLog.statusMessage, EXTERNAL_FAULT);
          await SmsLogService.create({
            data: smsLog,
            props: {
              isRoot: true,
            },
          });
          if (!project.notEnabledSmsOrCallNotificationSentToOwners) {
            await ProjectService.updateOneById({
              data: {
                notEnabledSmsOrCallNotificationSentToOwners: true,
              },
              id: project.id!,
              props: {
                isRoot: true,
              },
            });
            await ProjectService.sendEmailToProjectOwners(
              project.id!,
              "SMS notifications not enabled for " + (project.name || ""),
              `We tried to send an SMS to ${to.toString()} with message: <br/> <br/> ${loggedMessageHtml} <br/> <br/> This SMS was not sent. ${ProjectNotificationChannelOwnerNotice.getHtml(
                {
                  channel: ProjectNotificationChannel.SMS,
                  projectId: project.id!,
                },
              )}`,
            );
          }
          return smsLog.statusMessage!;
        }

        if (shouldChargeForSMS) {
          // check if auto recharge is enabled and current balance is low.
          let updatedBalance: number =
            project.smsOrCallCurrentBalanceInUSDCents!;
          try {
            updatedBalance = await NotificationService.rechargeIfBalanceIsLow(
              project.id!,
            );
          } catch (err) {
            logger.error(err);
          }

          project.smsOrCallCurrentBalanceInUSDCents = updatedBalance;

          /*
           * Nothing left, or less than this SMS costs. The log (which the
           * project's members read, as they read a person's on-call
           * timeline) says who can add balance and where; the owners, who
           * may, are told to, with a link - once, until the balance is
           * topped up again (Utils/Project/ProjectBalance).
           */
          const balanceInUSDCents: number =
            project.smsOrCallCurrentBalanceInUSDCents || 0;

          if (!balanceInUSDCents || balanceInUSDCents < smsCostInUSDCents) {
            const shortfall: {
              channel: ProjectNotificationChannel;
              balanceInUSDCents: number;
              costInUSDCents: number;
            } = {
              channel: ProjectNotificationChannel.SMS,
              balanceInUSDCents: balanceInUSDCents,
              costInUSDCents: smsCostInUSDCents,
            };

            smsLog.status = SmsStatus.LowBalance;
            smsLog.statusMessage =
              getProjectBalanceMessageNotSentReason(shortfall);
            // Tenant billing state, not a defect — the owners get emailed below.
            logger.error(smsLog.statusMessage, EXTERNAL_FAULT);
            await SmsLogService.create({
              data: smsLog,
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
              await ProjectService.sendEmailToProjectOwners(
                project.id!,
                "Low SMS and Call Balance for " + (project.name || ""),
                `We tried to send an SMS to ${to.toString()} with message: <br/> <br/> ${loggedMessageHtml} <br/> <br/> This SMS was not sent. ${SafeHtml.escape(
                  getProjectBalanceShortfallSentence(shortfall),
                )} ${ProjectBalanceOwnerNotice.getHtml({
                  balance: ProjectBalanceType.SmsOrCall,
                  projectId: project.id!,
                })}`,
              );
            }
            return smsLog.statusMessage!;
          }
        }
      }

      /*
       * Persist the log BEFORE sending so Twilio's asynchronous delivery-status
       * callback (which can arrive within milliseconds) has a row to update. The
       * row id plus an unguessable, never-exposed token authenticate the callback.
       * We only track delivery for project-scoped sends (which is when logs persist).
       */
      let statusCallbackUrl: string | undefined = undefined;
      let gatewayStatusCallbackUrl: string | undefined = undefined;

      if (options.projectId) {
        smsLog.status = SmsStatus.Sending;

        const shouldAttachStatusCallback: boolean = Boolean(
          Host && (!gateway || gateway.enableStatusCallback === true),
        );

        if (shouldAttachStatusCallback) {
          smsLog.statusCallbackToken = ObjectID.generate().toString();
        }

        const createdSmsLog: SmsLog = await SmsLogService.create({
          data: smsLog,
          props: {
            isRoot: true,
          },
        });
        smsLogId = createdSmsLog.id;

        if (Host && smsLogId && smsLog.statusCallbackToken) {
          if (gateway) {
            // Says whose gateway the SMS went out on, as Twilio's callback does.
            gatewayStatusCallbackUrl = withProviderConfig(
              `${HttpProtocol}${Host}/notification/call-and-sms-gateway/status-callback/sms/${smsLogId.toString()}/${smsLog.statusCallbackToken}`,
              customNonTwilioProvider
                ? NotificationProviderConfig.Project
                : NotificationProviderConfig.Global,
            );
          } else {
            statusCallbackUrl = withRetryOnServerError(
              withProviderConfig(
                `${HttpProtocol}${Host}/notification/sms/status-callback/${smsLogId.toString()}/${smsLog.statusCallbackToken}`,
                hasProjectConfig
                  ? NotificationProviderConfig.Project
                  : NotificationProviderConfig.Global,
              ),
            );
          }
        }
      }

      if (activeNonTwilioProvider) {
        const providerImpl: ISmsProvider | undefined = SmsProviderRegistry.get(
          activeNonTwilioProvider.providerType,
        );

        if (!providerImpl) {
          throw new BadDataException(
            `SMS provider "${activeNonTwilioProvider.providerType}" is not registered.`,
          ).asUserError();
        }

        hasReachedProvider = true;

        const providerResult: SmsProviderSendResult =
          await providerImpl.sendSms({
            to,
            message,
            config: activeNonTwilioProvider,
            smsLogId: smsLogId || undefined,
            projectId: project?.id || options.projectId,
            projectName: project?.name,
            isSensitive: Boolean(options.isSensitive),
            statusCallbackUrl,
            providerConfig: customNonTwilioProvider
              ? NotificationProviderConfig.Project
              : NotificationProviderConfig.Global,
            actions: options.userOnCallLogTimelineId
              ? await CustomChannelActionToken.getActionLinks(
                  options.userOnCallLogTimelineId,
                )
              : undefined,
          });

        if (providerResult.fromNumber) {
          smsLog.fromNumber = providerResult.fromNumber;
        }

        if (providerResult.providerMessageId) {
          smsLog.providerMessageId = providerResult.providerMessageId;
        }

        if (providerResult.errorCode) {
          smsLog.errorCode = providerResult.errorCode;
        }

        smsLog.status = providerResult.status;
        smsLog.statusMessage = providerResult.statusMessage;
        isTakenByProvider = !SmsService.isFailureStatus(smsLog.status);

        if (SmsService.isFailureStatus(smsLog.status)) {
          dispatch.markFailed();
        } else {
          dispatch.markSucceeded();

          if (isServersOwnSms) {
            await ServerSendingOutcomes.recordSucceeded(
              ServerSendingChannel.SMS,
              to.toString(),
            );
          }
        }
      } else if (gateway) {
        const gatewayMessageId: string = (
          smsLogId || ObjectID.generate()
        ).toString();
        const payload: ReturnType<typeof buildCallAndSmsGatewayMessagePayload> =
          buildCallAndSmsGatewayMessagePayload({
            event: CallAndSmsGatewayEvent.Sms,
            id: gatewayMessageId,
            sentAt: OneUptimeDate.getCurrentDate(),
            to: to.toString(),
            message: message,
            isSensitive: Boolean(options.isSensitive),
            project:
              project && project.id
                ? { id: project.id.toString(), name: project.name || "" }
                : undefined,
            actions: options.userOnCallLogTimelineId
              ? await CustomChannelActionToken.getActionLinks(
                  options.userOnCallLogTimelineId,
                )
              : undefined,
            statusCallbackUrl: gatewayStatusCallbackUrl,
          });

        // Handed to the gateway from here on.
        hasReachedProvider = true;

        const result: CallAndSmsGatewayResult =
          await CallAndSmsGatewayService.send({
            gateway: gateway,
            event: CallAndSmsGatewayEvent.Sms,
            payload: payload,
          });

        if (!result.ok) {
          // The installation's own gateway refused it, or was not reached.
          isGatewayFailure = true;

          if (result.statusCode) {
            smsLog.errorCode = result.statusCode.toString();
          }

          throw new BadDataException(result.message).asUserError();
        }

        dispatch.markSucceeded();

        if (isServersOwnSms) {
          await ServerSendingOutcomes.recordSucceeded(
            ServerSendingChannel.SMS,
            to.toString(),
          );
        }

        smsLog.status = SmsStatus.Sent;
        smsLog.statusMessage = result.message;
        isTakenByProvider = true;
      } else {
        if (!client || !fromNumber) {
          // Not reached: an SMS with no gateway was refused above without an account.
          throw new BadDataException(
            getNoTwilioAccountMessage(TwilioMessageKind.SMS, {
              projectConfigUse: options.customTwilioConfig?.use,
              isStatusPageConfig: Boolean(options.statusPageId),
            }),
          ).asUserError();
        }

        // Handed to Twilio from here on.
        hasReachedProvider = true;

        const twillioMessage: MessageInstance = await twilioTries.run(
          (): Promise<MessageInstance> => {
            return client.messages.create({
              body: message,
              to: to.toString(),
              from: fromNumber.toString(), // From a valid Twilio number
              ...(statusCallbackUrl
                ? { statusCallback: statusCallbackUrl }
                : {}),
            });
          },
        );

        /*
         * messages.create resolves once Twilio accepts the message (typically status
         * "queued"/"accepted"). The terminal delivered/undelivered/failed state arrives
         * later via the status callback above.
         */
        smsLog.status =
          SmsService.mapProviderStatusToSmsStatus(twillioMessage.status) ||
          SmsStatus.Sent;
        smsLog.statusMessage = getMessageIdStatusMessage(twillioMessage.sid);
        smsLog.providerMessageId = twillioMessage.sid;
        isTakenByProvider = !SmsService.isFailureStatus(smsLog.status);

        // Accepted - unless Twilio answered with a status that already failed.
        if (SmsService.isFailureStatus(smsLog.status)) {
          dispatch.markFailed();
        } else {
          dispatch.markSucceeded();

          // What Twilio took, for whoever waits on how it ends (#12936).
          if (options.onAccepted) {
            const messageSid: string = twillioMessage.sid;
            const twilioClient: Twilio.Twilio = client;

            options.onAccepted({
              sid: messageSid,
              from: fromNumber.toString(),
              readStanding: async (): Promise<{
                status: string;
                errorCode: number | null;
              }> => {
                const standing: MessageInstance = await twilioClient
                  .messages(messageSid)
                  .fetch();

                return {
                  status: standing.status,
                  errorCode: standing.errorCode ?? null,
                };
              },
            });
          }

          // The server's own Twilio account took it (ServerSendingStatus), to this number too.
          if (!customTwilioConfig) {
            await ServerSendingOutcomes.recordSucceeded(
              ServerSendingChannel.SMS,
              to.toString(),
            );
          }

          // Or the project's own Twilio config did (ProjectSendingStatus, #12937).
          await ProjectSendingOutcomes.recordTwilioSucceeded({
            projectId: options.projectId,
            config: customTwilioConfig,
            kind: TwilioMessageKind.SMS,
          });
        }
      }

      logger.debug("SMS message sent successfully.");
      logger.debug(smsLog.statusMessage);

      if (shouldChargeForSMS && project) {
        smsLog.smsCostInUSDCents = smsCostInUSDCents;

        // Paid in one statement, from whatever the balance is now.
        await MessagingBalance.payForSentMessage({
          projectId: project.id!,
          channel: ProjectNotificationChannel.SMS,
          costInUSDCents: smsCostInUSDCents,
        });
      }
    } catch (e: any) {
      if (isTakenByProvider) {
        /*
         * The gateway or Twilio took the SMS: it went out (#12947). What
         * failed after leaves it sent, at its cost - an SMS said not sent
         * might be sent again - and is the server's own, for its log.
         */
        logger.error(
          "SMS message went out; something failed after the provider took it.",
        );
        logger.error(e);
      } else {
        smsLog.smsCostInUSDCents = 0;
        smsLog.status = SmsStatus.Error;
        smsLog.statusMessage =
          e && e.message ? e.message.toString() : e.toString();

        /*
         * Twilio SDK errors expose a numeric `code` (e.g. 21211). Surface it so
         * operators can see exactly why a send was rejected.
         */
        if (!isGatewayFailure && e && (e.code || e.code === 0)) {
          smsLog.errorCode = e.code.toString();
        }

        /*
         * Why, as OneUptime Health > Delivery counts it (#12948): the
         * gateway's HTTP status, or Twilio's code - read here, as the error
         * thrown on keeps Twilio's words but not its code.
         */
        dispatch.setFailureReason(
          isGatewayFailure
            ? NotificationDeliveryReason.of(
                NotificationDeliveryReasonSource.Http,
                smsLog.errorCode,
              )
            : NotificationDeliveryReason.fromError(
                e,
                NotificationDeliveryReasonSource.Twilio,
              ),
        );

        logger.error("SMS message failed to send.");
        logger.error(smsLog.statusMessage);

        /*
         * The server's own gateway or Twilio account refused it, or was not
         * reached: whose it is by Twilio's code, so one number's refusal is
         * kept with that number and never says SMS fails (#12941).
         */
        if (hasReachedProvider && isServersOwnSms) {
          const failure: TwilioSendFailureOutcome =
            TwilioSendError.getServerSendFailure({
              error: e,
              statusMessage: smsLog.statusMessage!,
              recipient: to.toString(),
            });

          await ServerSendingOutcomes.recordFailed(
            ServerSendingChannel.SMS,
            failure.reason,
            { scope: failure.scope, recipient: failure.recipient },
          );
        }

        // Twilio's refusal keeps its words on the way out (TwilioSendError).
        smsError = TwilioSendError.toSendError(e, TwilioSendKind.SMS) as Error;

        /*
         * The project's own Twilio config refused it, or was not reached:
         * written on that config, for its owners (ProjectSendingStatus,
         * #12937). A refusal of this one number is not the config's.
         */
        if (hasReachedProvider && !isServersOwnSms) {
          await ProjectSendingOutcomes.recordTwilioFailed({
            projectId: options.projectId,
            config: options.customTwilioConfig,
            kind: TwilioMessageKind.SMS,
            error: e,
            reason: smsLog.statusMessage,
          });
        }
      }
    }

    // How many times it was handed to Twilio, when it was (#12947).
    if (twilioTries.count > 0) {
      smsLog.attempts = twilioTries.count;
    }

    if (options.projectId) {
      if (smsLogId) {
        /*
         * Row was inserted before the send — persist the resulting state.
         * Runs once per SMS. SmsLog has update workflows disabled and no
         * audit/realtime decorators or service update hooks, so the full
         * update pipeline (re-SELECT + save transaction) is pure overhead —
         * a single hookless UPDATE is equivalent.
         *
         * Only while the log still says Sending, in the same statement:
         * Twilio's delivery callback (API/SMS.ts) can land first - within
         * milliseconds of the send - and what it wrote, Delivered say, says
         * more than the send's Sent. Putting Sent back would show a
         * delivered SMS as only sent, and count it again when Twilio
         * repeats the callback.
         */
        const isSendResultWritten: boolean =
          await SmsLogService.compareAndSetColumnsByIdWithoutHooks({
            id: smsLogId,
            data: {
              status: smsLog.status!,
              statusMessage: smsLog.statusMessage!,
              smsCostInUSDCents: smsLog.smsCostInUSDCents!,
              ...(smsLog.providerMessageId
                ? { providerMessageId: smsLog.providerMessageId }
                : {}),
              ...(smsLog.errorCode ? { errorCode: smsLog.errorCode } : {}),
              ...(smsLog.attempts ? { attempts: smsLog.attempts } : {}),
            },
            expectedData: {
              status: SmsStatus.Sending,
            },
          });

        if (!isSendResultWritten) {
          /*
           * The callback was first: its status, its message - which names
           * the message's id, as Twilio's callback always carries it - and
           * its error code stay, as they would after a callback that came
           * second. What the SMS cost is the send's alone.
           */
          await SmsLogService.updateColumnsByIdWithoutHooks({
            id: smsLogId,
            data: {
              smsCostInUSDCents: smsLog.smsCostInUSDCents!,
              ...(smsLog.attempts ? { attempts: smsLog.attempts } : {}),
            },
          });
        }
      } else {
        // Send failed before the row could be inserted (e.g. missing Twilio config).
        await SmsLogService.create({
          data: smsLog,
          props: {
            isRoot: true,
          },
        });
      }
    }

    if (options.userOnCallLogTimelineId) {
      /*
       * Delivery is confirmed asynchronously via the status callback, so at this
       * point a successful submit is "Sent". Only the synchronous failure states
       * count as an error here. Written only while the page's timeline entry still
       * says Sending (OnCallNotificationStatus): a callback that already wrote a
       * failed delivery there, or the person's acknowledgement, stays.
       */
      await recordSendResult({
        userOnCallLogTimelineId: options.userOnCallLogTimelineId,
        isSent: !SmsService.isFailureStatus(smsLog.status),
        statusMessage: smsLog.statusMessage!,
      });
    }

    if (smsError) {
      throw smsError;
    }

    return null;
  }

  /**
   * Maps a Twilio message status (from the create response or a status callback)
   * to our SmsStatus lifecycle. Returns null for statuses we don't track (e.g.
   * inbound "received"), so callers can keep the existing status.
   */
  public static mapProviderStatusToSmsStatus(
    providerStatus: string | undefined | null,
  ): SmsStatus | null {
    switch ((providerStatus || "").toLowerCase()) {
      case "queued":
      case "accepted":
      case "scheduled":
      case "sending":
        return SmsStatus.Sending;
      case "sent":
        return SmsStatus.Sent;
      case "delivered":
      case "partially_delivered":
        return SmsStatus.Delivered;
      case "undelivered":
        return SmsStatus.Undelivered;
      case "failed":
      case "canceled":
        return SmsStatus.Failed;
      default:
        return null;
    }
  }

  /**
   * Whether a status represents a definitive failure (as opposed to a pending or
   * successful state). Used to map SMS outcomes onto on-call notification status.
   */
  public static isFailureStatus(status: SmsStatus | undefined): boolean {
    return (
      status === SmsStatus.Error ||
      status === SmsStatus.Failed ||
      status === SmsStatus.Undelivered ||
      status === SmsStatus.LowBalance
    );
  }
}
