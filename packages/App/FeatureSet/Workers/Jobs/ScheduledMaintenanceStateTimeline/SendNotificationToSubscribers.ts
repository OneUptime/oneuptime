import RunCron from "../../Utils/Cron";
import Hostname from "Common/Types/API/Hostname";
import Protocol from "Common/Types/API/Protocol";
import URL from "Common/Types/API/URL";
import OneUptimeDate from "Common/Types/Date";
import Dictionary from "Common/Types/Dictionary";
import EmailTemplateType from "Common/Types/Email/EmailTemplateType";
import ObjectID from "Common/Types/ObjectID";
import SMS from "Common/Types/SMS/SMS";
import { EVERY_MINUTE } from "Common/Utils/CronTime";
import DatabaseConfig from "Common/Server/DatabaseConfig";
import MailService from "Common/Server/Services/MailService";
import ProjectCallSMSConfigService from "Common/Server/Services/ProjectCallSMSConfigService";
import CallAndSmsProviderResolver from "Common/Types/CallAndSMS/CallAndSmsProviderResolver";
import { TwilioMessageKind } from "Common/Utils/Project/TwilioAccount";
import ProjectSmtpConfigService from "Common/Server/Services/ProjectSmtpConfigService";
import ScheduledMaintenanceService from "Common/Server/Services/ScheduledMaintenanceService";
import ScheduledMaintenanceStateTimelineService from "Common/Server/Services/ScheduledMaintenanceStateTimelineService";
import SmsService from "Common/Server/Services/SmsService";
import AffectedStatusPageResources from "Common/Server/Utils/StatusPage/AffectedStatusPageResources";
import BlockedProjectStatusPages from "Common/Server/Utils/StatusPage/BlockedProjectStatusPages";
import SubscriberNotificationFanOut from "Common/Server/Utils/StatusPage/SubscriberNotificationFanOut";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import StatusPageService, {
  Service as StatusPageServiceType,
} from "Common/Server/Services/StatusPageService";
import StatusPageSubscriberService from "Common/Server/Services/StatusPageSubscriberService";
import StatusPageSubscriberNotificationTemplateService, {
  Service as StatusPageSubscriberNotificationTemplateServiceClass,
  SubscriberNotificationEmailBodyTemplateVariables,
} from "Common/Server/Services/StatusPageSubscriberNotificationTemplateService";
import SafeHtml from "Common/Types/SafeHtml";
import StatusPageSubscriberNotificationTemplate from "Common/Models/DatabaseModels/StatusPageSubscriberNotificationTemplate";
import StatusPageSubscriberNotificationEventType from "Common/Types/StatusPage/StatusPageSubscriberNotificationEventType";
import StatusPageSubscriberNotificationMethod from "Common/Types/StatusPage/StatusPageSubscriberNotificationMethod";
import Markdown, { MarkdownContentType } from "Common/Server/Types/Markdown";
import EmailColorUtil from "Common/Utils/Email/EmailColorUtil";
import logger, { EXTERNAL_FAULT } from "Common/Server/Utils/Logger";
import ScheduledMaintenance from "Common/Models/DatabaseModels/ScheduledMaintenance";
import ScheduledMaintenanceStateTimeline from "Common/Models/DatabaseModels/ScheduledMaintenanceStateTimeline";
import StatusPage from "Common/Models/DatabaseModels/StatusPage";
import StatusPageResource from "Common/Models/DatabaseModels/StatusPageResource";
import StatusPageSubscriber from "Common/Models/DatabaseModels/StatusPageSubscriber";
import StatusPageEventType from "Common/Types/StatusPage/StatusPageEventType";
import StatusPageSubscriberNotificationStatus from "Common/Types/StatusPage/StatusPageSubscriberNotificationStatus";
import { STATUS_PAGE_OF_BLOCKED_PROJECT_SENDS_NOTHING_MESSAGE } from "Common/Types/StatusPage/StatusPageProjectBlock";
import ScheduledMaintenanceFeedService from "Common/Server/Services/ScheduledMaintenanceFeedService";
import { ScheduledMaintenanceFeedEventType } from "Common/Models/DatabaseModels/ScheduledMaintenanceFeed";
import { Blue500, Yellow500 } from "Common/Types/BrandColors";
import SlackUtil from "Common/Server/Utils/Workspace/Slack/Slack";
import MicrosoftTeamsUtil from "Common/Server/Utils/Workspace/MicrosoftTeams/MicrosoftTeams";
import StatusPageSubscriberWebhookUtil from "Common/Server/Utils/StatusPageSubscriberWebhook";
import StatusPageResourceUtil from "Common/Server/Utils/StatusPageResource";
import StatusPageEmailLogo from "Common/Server/Utils/StatusPage/StatusPageEmailLogo";
import SubscriberMarkdownTemplateValues from "Common/Server/Utils/StatusPage/SubscriberMarkdownTemplateValues";
import { mdText } from "Common/Utils/Markdown/FeedMarkdown";
import { isSendingSubscriberNotifications } from "Common/Types/StatusPage/SubscriberNotificationsSwitch";
import ScheduledMaintenancePublication, {
  NOT_PUBLISHED_YET_SKIPPED_MESSAGE,
  ScheduledMaintenancePublicationState,
} from "Common/Types/ScheduledMaintenance/ScheduledMaintenancePublication";
import SubscriberLanguage from "Common/Server/Utils/StatusPage/SubscriberLanguage";
import SubscriberTemplateValues from "Common/Server/Utils/StatusPage/SubscriberTemplateValues";
import { StateListType } from "Common/Utils/StateOrder";
import SubscriberMessageText, {
  SubscriberChatText,
} from "Common/Server/Utils/StatusPage/SubscriberMessageText";
import StateChangeNoteMessage, {
  StateChangeNoteText,
} from "Common/Types/StatusPage/StateChangeNoteMessage";
import { writeInLanguage } from "Common/Server/Utils/ServerTranslation";
import { DEFAULT_READER_LANGUAGE } from "Common/Types/ReaderLanguage";
import { translationKey, Translator } from "Common/Types/Translator";

/*
 * What subscribers are told when an event's state changes, in each
 * subscriber's language (Common/Server/Locales).
 */
const STATE_CHANGE_TEXT: {
  readonly chatHeading: string;
  readonly chatEvent: string;
  readonly chatStateChangedTo: string;
} = {
  chatHeading: translationKey(
    "Scheduled Maintenance State Update - {{statusPageName}}",
  ),
  chatEvent: translationKey("Event:"),
  chatStateChangedTo: translationKey("State Changed To:"),
};

RunCron(
  "ScheduledMaintenanceStateTimeline:SendNotificationToSubscribers",
  { schedule: EVERY_MINUTE, runOnStartup: false },
  async (deadline: JobDeadline = JobDeadline.none()) => {
    const host: Hostname = await DatabaseConfig.getHost();
    const httpProtocol: Protocol = await DatabaseConfig.getHttpProtocol();

    const scheduledEventStateTimelines: Array<ScheduledMaintenanceStateTimeline> =
      await ScheduledMaintenanceStateTimelineService.findAllBy({
        query: {
          subscriberNotificationStatus:
            StatusPageSubscriberNotificationStatus.Pending,
          shouldStatusPageSubscribersBeNotified: true,
        },
        props: {
          isRoot: true,
        },
        select: {
          _id: true,
          scheduledMaintenanceId: true,
          scheduledMaintenanceStateId: true,
          scheduledMaintenanceState: {
            name: true,
            color: true,
            isScheduledState: true,
          },
        },
      });

    for (const scheduledEventStateTimeline of scheduledEventStateTimelines) {
      try {
        // Set status to InProgress
        await ScheduledMaintenanceStateTimelineService.updateOneById({
          id: scheduledEventStateTimeline.id!,
          data: {
            subscriberNotificationStatus:
              StatusPageSubscriberNotificationStatus.InProgress,
          },
          props: {
            isRoot: true,
            ignoreHooks: true,
          },
        });

        if (
          !scheduledEventStateTimeline.scheduledMaintenanceId ||
          !scheduledEventStateTimeline.scheduledMaintenanceStateId
        ) {
          await ScheduledMaintenanceStateTimelineService.updateOneById({
            id: scheduledEventStateTimeline.id!,
            data: {
              subscriberNotificationStatus:
                StatusPageSubscriberNotificationStatus.Skipped,
              subscriberNotificationStatusMessage:
                "Missing scheduled maintenance or state reference. Skipping notifications.",
            },
            props: { isRoot: true, ignoreHooks: true },
          });
          continue;
        }

        if (!scheduledEventStateTimeline.scheduledMaintenanceState?.name) {
          await ScheduledMaintenanceStateTimelineService.updateOneById({
            id: scheduledEventStateTimeline.id!,
            data: {
              subscriberNotificationStatus:
                StatusPageSubscriberNotificationStatus.Skipped,
              subscriberNotificationStatusMessage:
                "Scheduled maintenance state has no name. Skipping notifications.",
            },
            props: { isRoot: true, ignoreHooks: true },
          });
          continue;
        }

        if (
          scheduledEventStateTimeline.scheduledMaintenanceState
            ?.isScheduledState
        ) {
          await ScheduledMaintenanceStateTimelineService.updateOneById({
            id: scheduledEventStateTimeline.id!,
            data: {
              subscriberNotificationStatus:
                StatusPageSubscriberNotificationStatus.Skipped,
              subscriberNotificationStatusMessage:
                "Notification already sent when the scheduled maintenance was created. So, maintenance event state change notifiction is skipped.",
            },
            props: { isRoot: true, ignoreHooks: true },
          });
          continue;
        }

        // get all scheduled events of all the projects.
        const event: ScheduledMaintenance | null =
          await ScheduledMaintenanceService.findOneById({
            id: scheduledEventStateTimeline.scheduledMaintenanceId!,
            props: {
              isRoot: true,
            },

            select: {
              _id: true,
              title: true,
              description: true,
              startsAt: true,
              projectId: true,
              monitors: {
                _id: true,
              },
              statusPages: {
                _id: true,
              },
              isVisibleOnStatusPage: true,
              publishOnStatusPageAt: true,
              scheduledMaintenanceNumber: true,
              scheduledMaintenanceNumberWithPrefix: true,
            },
          });

        if (!event) {
          await ScheduledMaintenanceStateTimelineService.updateOneById({
            id: scheduledEventStateTimeline.id!,
            data: {
              subscriberNotificationStatus:
                StatusPageSubscriberNotificationStatus.Skipped,
              subscriberNotificationStatusMessage:
                "Related scheduled maintenance not found. Skipping notifications.",
            },
            props: { isRoot: true, ignoreHooks: true },
          });
          continue;
        }

        /*
         * Only an event shown on its status pages tells their subscribers
         * it moved on: not one hidden from them, nor one kept to the team
         * until its publish time - its subscribers hear of it when it is
         * published, and see its state on the page from then on.
         */
        const publication: ScheduledMaintenancePublicationState =
          ScheduledMaintenancePublication.getState(event);

        if (publication !== ScheduledMaintenancePublicationState.Published) {
          await ScheduledMaintenanceStateTimelineService.updateOneById({
            id: scheduledEventStateTimeline.id!,
            data: {
              subscriberNotificationStatus:
                StatusPageSubscriberNotificationStatus.Skipped,
              subscriberNotificationStatusMessage:
                publication === ScheduledMaintenancePublicationState.Hidden
                  ? "Scheduled maintenance is not visible on status page. Skipping notifications."
                  : NOT_PUBLISHED_YET_SKIPPED_MESSAGE,
            },
            props: { isRoot: true, ignoreHooks: true },
          });
          continue; // skip if not shown on status page.
        }

        /*
         * The resources the event affects on each status page: its monitors,
         * and the monitor groups that hold them.
         */
        const statusPageToResources: Dictionary<Array<StatusPageResource>> =
          await AffectedStatusPageResources.findForMonitors({
            monitors: event.monitors || [],
            statusPages: event.statusPages || [],
            select: {
              _id: true,
              displayName: true,
              statusPageId: true,
              statusPageGroupId: true,
              statusPageGroup: {
                name: true,
              },
            },
          });

        const statusPages: Array<StatusPage> =
          await StatusPageSubscriberService.getStatusPagesToSendNotification(
            event.statusPages?.map((i: StatusPage) => {
              return i.id!;
            }) || [],
          );

        /*
         * The pages of a blocked project send nothing, and are left out of
         * the pages to send from. Say so, rather than that every page hides
         * maintenance events or had no matching subscriber.
         */
        if (
          statusPages.length === 0 &&
          (await BlockedProjectStatusPages.isProjectBlocked(event.projectId))
        ) {
          await ScheduledMaintenanceStateTimelineService.updateOneById({
            id: scheduledEventStateTimeline.id!,
            data: {
              subscriberNotificationStatus:
                StatusPageSubscriberNotificationStatus.Skipped,
              subscriberNotificationStatusMessage:
                STATUS_PAGE_OF_BLOCKED_PROJECT_SENDS_NOTHING_MESSAGE,
            },
            props: { isRoot: true, ignoreHooks: true },
          });
          continue;
        }

        /*
         * {{scheduledMaintenanceDescription}} in the format each channel
         * renders: HTML for a custom email body (BlankTemplate adds no markup
         * of its own), plain text for SMS and the email subject, and the
         * Markdown as written for Slack and Teams. It does not vary per status
         * page or subscriber, so it is converted once per state change.
         */
        const descriptionHtml: string = await Markdown.convertToHTML(
          event.description || "",
          MarkdownContentType.Email,
        );
        const descriptionPlainText: string = Markdown.convertToPlainText(
          event.description || "",
        );

        const notificationState: {
          sentToAtLeastOneSubscriber: boolean;
          stoppedAtDeadline: boolean;
        } = {
          sentToAtLeastOneSubscriber: false,
          stoppedAtDeadline: false,
        };

        for (const statuspage of statusPages) {
          if (!statuspage.id) {
            continue;
          }

          // The page sends its subscribers nothing (Send Notifications to Subscribers off).
          if (!isSendingSubscriberNotifications(statuspage)) {
            logger.debug(
              `Status page ${statuspage.id} does not send notifications to its subscribers; skipping.`,
            );
            continue;
          }

          if (!statuspage.showScheduledMaintenanceEventsOnStatusPage) {
            continue; // Do not send notification to subscribers if scheduledMaintenances are not visible on status page.
          }

          const statusPageURL: string =
            await StatusPageService.getStatusPageURL(statuspage.id);

          const statusPageName: string =
            statuspage.pageTitle || statuspage.name || "Status Page";

          const scheduledEventDetailsUrl: string =
            event.id && statusPageURL
              ? URL.fromString(statusPageURL)
                  .addRoute(`/scheduled-events/${event.id.toString()}`)
                  .toString()
              : statusPageURL;

          /*
           * The HTML list (escaped names, "<br/>" between groups) is only for
           * email bodies; SMS, Slack, Teams, subjects and webhooks get the
           * plain-text list.
           */
          const resourcesAffectedString: string =
            StatusPageResourceUtil.getResourcesGroupedByGroupName(
              statusPageToResources[statuspage._id!] || [],
              "", // Use empty string as default for backward compatibility
            );
          const resourcesAffectedPlainText: string =
            StatusPageResourceUtil.getResourcesGroupedByGroupNameAsPlainText(
              statusPageToResources[statuspage._id!] || [],
              "",
            );

          const scheduledAtString: string =
            OneUptimeDate.getDateAsUserFriendlyFormattedString(event.startsAt!);

          // Fetch custom templates for this status page (if any)
          const [emailTemplate, smsTemplate, slackTemplate, teamsTemplate]: [
            StatusPageSubscriberNotificationTemplate | null,
            StatusPageSubscriberNotificationTemplate | null,
            StatusPageSubscriberNotificationTemplate | null,
            StatusPageSubscriberNotificationTemplate | null,
          ] = await Promise.all([
            StatusPageSubscriberNotificationTemplateService.getTemplateForStatusPage(
              {
                statusPageId: statuspage.id!,
                eventType:
                  StatusPageSubscriberNotificationEventType.SubscriberScheduledMaintenanceStateChanged,
                notificationMethod:
                  StatusPageSubscriberNotificationMethod.Email,
              },
            ),
            StatusPageSubscriberNotificationTemplateService.getTemplateForStatusPage(
              {
                statusPageId: statuspage.id!,
                eventType:
                  StatusPageSubscriberNotificationEventType.SubscriberScheduledMaintenanceStateChanged,
                notificationMethod: StatusPageSubscriberNotificationMethod.SMS,
              },
            ),
            StatusPageSubscriberNotificationTemplateService.getTemplateForStatusPage(
              {
                statusPageId: statuspage.id!,
                eventType:
                  StatusPageSubscriberNotificationEventType.SubscriberScheduledMaintenanceStateChanged,
                notificationMethod:
                  StatusPageSubscriberNotificationMethod.Slack,
              },
            ),
            StatusPageSubscriberNotificationTemplateService.getTemplateForStatusPage(
              {
                statusPageId: statuspage.id!,
                eventType:
                  StatusPageSubscriberNotificationEventType.SubscriberScheduledMaintenanceStateChanged,
                notificationMethod:
                  StatusPageSubscriberNotificationMethod.MicrosoftTeams,
              },
            ),
          ]);

          /*
           * Every variable SubscriberNotificationTemplateVariables advertises
           * for the state changed event, built once per status page. The
           * values that depend on the channel's format (the description and
           * the resource list) are added by the three objects below, and
           * every channel adds the subscriber's unsubscribeUrl, so no channel
           * can miss a variable the others have.
           * {{scheduledMaintenanceState}} is the state the maintenance just
           * moved to. {{scheduledAt}} is not advertised but has always been
           * passed, so templates that use it keep working.
           */
          const templateVariables: Record<string, string> =
            SubscriberTemplateValues.inPageLanguage(statuspage, {
              statusPageName: statusPageName,
              statusPageUrl: statusPageURL,
              detailsUrl: scheduledEventDetailsUrl,
              scheduledMaintenanceTitle: event.title || "",
              // A default state name, and the date, in the page's language.
              scheduledMaintenanceState: SubscriberTemplateValues.stateName(
                StateListType.ScheduledMaintenanceState,
                scheduledEventStateTimeline.scheduledMaintenanceState?.name,
              ),
              scheduledAt: SubscriberTemplateValues.date(event.startsAt),
            });

          /*
           * Custom templates get each value in the format their channel
           * renders: HTML for the email body (it is wrapped only by
           * BlankTemplate), plain text for SMS and the email subject, and
           * the Markdown as written for Slack and Teams. Only the email body
           * gets the "<br/>"-joined resource list.
           *
           * The shared values above are plain text: the email body escapes
           * them (compileEmailBodyTemplate), and only the values wrapped in
           * SafeHtml go into it as HTML.
           */
          const emailBodyTemplateVariables: SubscriberNotificationEmailBodyTemplateVariables =
            {
              ...templateVariables,
              resourcesAffected: SafeHtml.fromTrustedHtml(
                resourcesAffectedString,
              ),
              scheduledMaintenanceDescription:
                SafeHtml.fromTrustedHtml(descriptionHtml),
            };

          const plainTextTemplateVariables: Record<string, string> = {
            ...templateVariables,
            resourcesAffected: resourcesAffectedPlainText,
            scheduledMaintenanceDescription: descriptionPlainText,
          };

          /*
           * A custom Slack or Teams message is Markdown: every plain value -
           * the title, the status page's name, the state, the resource list -
           * is escaped, so it reads as typed and cannot become a link, an
           * image, raw HTML or a chat mention wherever the template places
           * it (SubscriberMarkdownTemplateValues). The addresses are
           * OneUptime's own; the description stays the Markdown it was
           * written as.
           */
          const markdownTemplateVariables: Record<string, string> = {
            ...SubscriberMarkdownTemplateValues.fromPlainValues({
              ...templateVariables,
              resourcesAffected: resourcesAffectedPlainText,
            }),
            scheduledMaintenanceDescription: event.description || "",
          };

          // The state the default Slack and Teams messages name.
          const stateName: string =
            scheduledEventStateTimeline.scheduledMaintenanceState?.name || "";

          // Send notifications to subscribers in keyset-paginated batches at bounded concurrency.
          const fanOutResult: {
            processedCount: number;
            stoppedAtDeadline: boolean;
          } = await SubscriberNotificationFanOut.forEachSubscriberPaginated({
            statusPageId: statuspage.id!,
            deadline: deadline,
            cursorKey: `sm-timeline:${scheduledEventStateTimeline.id?.toString() || ""}:${statuspage.id!.toString()}`,
            handler: async (
              subscriber: StatusPageSubscriber,
            ): Promise<void> => {
              if (!subscriber._id) {
                return;
              }

              const shouldNotifySubscriber: boolean =
                StatusPageSubscriberService.shouldSendNotification({
                  subscriber: subscriber,
                  statusPageResources:
                    statusPageToResources[statuspage._id!] || [],
                  statusPage: statuspage,
                  eventType: StatusPageEventType.ScheduledEvent,
                });

              if (!shouldNotifySubscriber) {
                return;
              }

              notificationState.sentToAtLeastOneSubscriber = true;
              const deliveries: Array<Promise<unknown>> = [];

              const unsubscribeUrl: string =
                StatusPageSubscriberService.getUnsubscribeLink(
                  URL.fromString(statusPageURL),
                  subscriber,
                ).toString();

              /*
               * The language this subscriber's messages are written in: their
               * own, else the page's (SubscriberLanguage).
               */
              const language: string = SubscriberLanguage.getLanguage({
                subscriber: subscriber,
                statusPage: statuspage,
              });

              /*
               * The default Slack and Teams message, in the subscriber's
               * language: Teams' with its lines one under the other.
               */
              const getChatMessage: (lineBreak: string) => string = (
                lineBreak: string,
              ): string => {
                return writeInLanguage(
                  language,
                  (translator: Translator): string => {
                    return [
                      mdText`## ${translator.translateTemplate(STATE_CHANGE_TEXT.chatHeading, { statusPageName: statusPageName })}`.toString(),
                      SubscriberMessageText.chatLine(
                        translator,
                        STATE_CHANGE_TEXT.chatEvent,
                        event.title || "",
                      ).toString(),
                      SubscriberMessageText.chatLine(
                        translator,
                        STATE_CHANGE_TEXT.chatStateChangedTo,
                        SubscriberMessageText.nameInLanguage(
                          translator,
                          StateListType.ScheduledMaintenanceState,
                          stateName,
                        ),
                      ).toString(),
                      SubscriberMessageText.chatLine(
                        translator,
                        SubscriberChatText.resourcesAffected,
                        resourcesAffectedPlainText,
                      ).toString(),
                      SubscriberMessageText.chatLinks(translator, {
                        statusPageUrl: statusPageURL,
                        unsubscribeUrl: unsubscribeUrl,
                      }).toString(),
                    ].join(lineBreak);
                  },
                );
              };

              // Add unsubscribeUrl to template variables for this subscriber
              const subscriberEmailBodyTemplateVariables: SubscriberNotificationEmailBodyTemplateVariables =
                {
                  ...emailBodyTemplateVariables,
                  unsubscribeUrl: unsubscribeUrl,
                };
              const subscriberPlainTextTemplateVariables: Record<
                string,
                string
              > = {
                ...plainTextTemplateVariables,
                unsubscribeUrl: unsubscribeUrl,
              };
              const subscriberMarkdownTemplateVariables: Record<
                string,
                string
              > = {
                ...markdownTemplateVariables,
                unsubscribeUrl: unsubscribeUrl,
              };

              if (subscriber.subscriberPhone) {
                let smsMessage: string;
                if (smsTemplate?.templateBody && statuspage.callSmsConfig) {
                  // Use custom template only when custom Twilio is configured
                  smsMessage =
                    StatusPageSubscriberNotificationTemplateServiceClass.compileTemplate(
                      smsTemplate.templateBody,
                      subscriberPlainTextTemplateVariables,
                    );
                } else {
                  // OneUptime's own words, in the subscriber's language.
                  smsMessage = writeInLanguage(
                    language,
                    (translator: Translator): string => {
                      return SubscriberMessageText.smsWithLinks(translator, {
                        sentences: [
                          translator.translateTemplate(
                            StateChangeNoteText.scheduledMaintenanceSmsHeadline,
                            {
                              title: event.title || "",
                              statusPageName: statusPageName,
                              state: SubscriberMessageText.stateName(
                                StateListType.ScheduledMaintenanceState,
                                stateName,
                              ),
                            },
                          ),
                        ],
                        detailsUrl: scheduledEventDetailsUrl,
                        unsubscribeUrl: unsubscribeUrl,
                      });
                    },
                  );
                }

                const sms: SMS = {
                  message: smsMessage,
                  to: subscriber.subscriberPhone,
                };

                // send sms here.
                deliveries.push(
                  SmsService.sendSms(sms, {
                    projectId: statuspage.projectId,
                    customTwilioConfig:
                      ProjectCallSMSConfigService.toTwilioConfig(
                        statuspage.callSmsConfig,
                      ),
                    ...CallAndSmsProviderResolver.toCustomProviderOption(
                      statuspage.callSmsConfig,
                      TwilioMessageKind.SMS,
                    ),
                    statusPageId: statuspage.id!,
                    scheduledMaintenanceId: event.id!,
                  }).catch((err: Error) => {
                    /*
                     * Delivery to a channel the SUBSCRIBER chose: their mailbox, their
                     * phone, their Slack/Teams webhook, their HTTP endpoint. A bounce, a
                     * 404 on a deleted webhook or an unreachable host is their side of the
                     * wire, not a OneUptime defect — and one status page can fan out to
                     * thousands of subscribers, so leaving these at ERROR buries real
                     * failures under a single tenant's dead webhook.
                     */
                    logger.error(err, EXTERNAL_FAULT);
                  }),
                );
              }

              if (subscriber.slackIncomingWebhookUrl) {
                let markdownMessage: string;
                if (slackTemplate?.templateBody) {
                  // Use custom template
                  markdownMessage =
                    StatusPageSubscriberNotificationTemplateServiceClass.compileTemplate(
                      slackTemplate.templateBody,
                      subscriberMarkdownTemplateVariables,
                    );
                } else {
                  // OneUptime's own words, in the subscriber's language.
                  markdownMessage = getChatMessage("\n\n");
                }

                // send Slack notification with markdown conversion
                deliveries.push(
                  SlackUtil.sendMessageToChannelViaIncomingWebhook({
                    url: subscriber.slackIncomingWebhookUrl,
                    text: SlackUtil.convertMarkdownToSlackRichText(
                      markdownMessage,
                    ),
                  }).catch((err: Error) => {
                    logger.error(err, EXTERNAL_FAULT);
                  }),
                );
              }

              if (subscriber.microsoftTeamsIncomingWebhookUrl) {
                let markdownMessage: string;
                if (teamsTemplate?.templateBody) {
                  // Use custom template
                  markdownMessage =
                    StatusPageSubscriberNotificationTemplateServiceClass.compileTemplate(
                      teamsTemplate.templateBody,
                      subscriberMarkdownTemplateVariables,
                    );
                } else {
                  // OneUptime's own words, in the subscriber's language.
                  markdownMessage = getChatMessage("\n");
                }

                // send Teams notification
                deliveries.push(
                  MicrosoftTeamsUtil.sendMessageToChannelViaIncomingWebhook({
                    url: subscriber.microsoftTeamsIncomingWebhookUrl,
                    text: markdownMessage,
                  }).catch((err: Error) => {
                    logger.error(err, EXTERNAL_FAULT);
                  }),
                );
              }

              if (subscriber.subscriberWebhook) {
                deliveries.push(
                  StatusPageSubscriberWebhookUtil.sendWebhookNotification({
                    webhookUrl: subscriber.subscriberWebhook,
                    isAddedByTeam: subscriber.isAddedByTeam,
                    payload: {
                      eventType: "ScheduledMaintenanceStateChanged",
                      statusPageId: statuspage.id!.toString(),
                      statusPageName: statusPageName,
                      statusPageUrl: statusPageURL,
                      unsubscribeUrl: unsubscribeUrl,
                      data: {
                        scheduledMaintenanceId: event.id?.toString() || "",
                        scheduledMaintenanceTitle: event.title || "",
                        // As written, like the maintenance note webhook.
                        scheduledMaintenanceDescription:
                          event.description || "",
                        scheduledMaintenanceState:
                          scheduledEventStateTimeline.scheduledMaintenanceState
                            ?.name || "",
                        resourcesAffected: resourcesAffectedPlainText,
                        detailsUrl: scheduledEventDetailsUrl,
                      },
                    },
                  }).catch((err: Error) => {
                    logger.error(err, EXTERNAL_FAULT);
                  }),
                );
              }

              if (subscriber.subscriberEmail) {
                // send email here.

                if (emailTemplate?.templateBody && statuspage.smtpConfig) {
                  // Use custom template with BlankTemplate only when custom SMTP is configured
                  const compiledBody: string =
                    StatusPageSubscriberNotificationTemplateServiceClass.compileEmailBodyTemplate(
                      emailTemplate.templateBody,
                      subscriberEmailBodyTemplateVariables,
                    );
                  const compiledSubject: string = emailTemplate.emailSubject
                    ? StatusPageSubscriberNotificationTemplateServiceClass.compileTemplate(
                        emailTemplate.emailSubject,
                        subscriberPlainTextTemplateVariables,
                      )
                    : writeInLanguage(
                        language,
                        (translator: Translator): string => {
                          return StateChangeNoteMessage.getScheduledMaintenanceCustomTemplateEmailSubject(
                            {
                              stateName: stateName,
                              eventTitle: event.title || "",
                              translator: translator,
                            },
                          );
                        },
                      );

                  deliveries.push(
                    MailService.sendMail(
                      {
                        toEmail: subscriber.subscriberEmail,
                        templateType: EmailTemplateType.BlankTemplate,
                        vars: {
                          body: compiledBody,
                        },
                        subject: compiledSubject,
                        isSubjectLiteral: true,
                      },
                      {
                        mailServer: ProjectSmtpConfigService.toEmailServer(
                          statuspage.smtpConfig,
                        ),
                        projectId: statuspage.projectId,
                        statusPageId: statuspage.id!,
                        scheduledMaintenanceId: event.id!,
                      },
                    ).catch((err: Error) => {
                      logger.error(err, EXTERNAL_FAULT);
                    }),
                  );
                } else {
                  // Use default hard-coded template
                  deliveries.push(
                    MailService.sendMail(
                      {
                        toEmail: subscriber.subscriberEmail,
                        templateType:
                          EmailTemplateType.SubscriberScheduledMaintenanceEventStateChanged,
                        vars: {
                          statusPageName: statusPageName,
                          statusPageUrl: statusPageURL,
                          detailsUrl: scheduledEventDetailsUrl,
                          logoUrl: StatusPageEmailLogo.getLogoUrl({
                            statusPage: statuspage,
                            host: host,
                            httpProtocol: httpProtocol,
                          }),
                          isPublicStatusPage: statuspage.isPublicStatusPage
                            ? "true"
                            : "false",
                          resourcesAffected: resourcesAffectedString,
                          // OneUptime's default name, in the subscriber's language.
                          eventState: writeInLanguage(
                            language,
                            (translator: Translator): string => {
                              return SubscriberMessageText.nameInLanguage(
                                translator,
                                StateListType.ScheduledMaintenanceState,
                                stateName,
                              );
                            },
                          ),
                          ...EmailColorUtil.getTemplateVariables(
                            "eventState",
                            scheduledEventStateTimeline
                              .scheduledMaintenanceState?.color,
                          ),
                          scheduledAt: scheduledAtString,
                          eventTitle: event.title || "",
                          unsubscribeUrl: unsubscribeUrl,
                          subscriberEmailNotificationFooterText:
                            StatusPageServiceType.getSubscriberEmailFooterText(
                              statuspage,
                            ),
                        },
                        subject: writeInLanguage(
                          language,
                          (translator: Translator): string => {
                            return StateChangeNoteMessage.getScheduledMaintenanceEmailSubject(
                              {
                                stateName: stateName,
                                eventTitle: event.title || "",
                                translator: translator,
                              },
                            );
                          },
                        ),
                        isSubjectLiteral: true,
                        // The template's own words, in the subscriber's language.
                        ...(language !== DEFAULT_READER_LANGUAGE
                          ? { language: language }
                          : {}),
                      },
                      {
                        mailServer: ProjectSmtpConfigService.toEmailServer(
                          statuspage.smtpConfig,
                        ),
                        projectId: statuspage.projectId,
                        statusPageId: statuspage.id!,
                        scheduledMaintenanceId: event.id!,
                      },
                    ).catch((err: Error) => {
                      logger.error(err, EXTERNAL_FAULT);
                    }),
                  );
                }
              }

              await Promise.all(deliveries);
            },
          });

          if (fanOutResult.stoppedAtDeadline) {
            notificationState.stoppedAtDeadline = true;
            break;
          }
        }

        if (notificationState.stoppedAtDeadline) {
          await ScheduledMaintenanceStateTimelineService.updateOneById({
            id: scheduledEventStateTimeline.id!,
            data: {
              subscriberNotificationStatus:
                StatusPageSubscriberNotificationStatus.Pending,
              subscriberNotificationStatusMessage:
                "Subscriber notification fan-out paused at job deadline and will resume from checkpoint on the next run.",
            },
            props: {
              isRoot: true,
              ignoreHooks: true,
            },
          });
          break;
        }

        if (notificationState.sentToAtLeastOneSubscriber) {
          const scheduledMaintenanceNumber: string =
            event.scheduledMaintenanceNumberWithPrefix ||
            event.scheduledMaintenanceNumber?.toString() ||
            " - ";
          const projectId: ObjectID = event.projectId!;
          const scheduledMaintenanceId: ObjectID = event.id!;

          await ScheduledMaintenanceFeedService.createScheduledMaintenanceFeedItem(
            {
              scheduledMaintenanceId: event.id!,
              projectId: event.projectId!,
              scheduledMaintenanceFeedEventType:
                ScheduledMaintenanceFeedEventType.SubscriberNotificationSent,
              displayColor: Blue500,
              feedInfoInMarkdown:
                mdText`📧 **Status Page Subscribers have been notified** about the state change of the [Scheduled Maintenance ${scheduledMaintenanceNumber}](${(await ScheduledMaintenanceService.getScheduledMaintenanceLinkInDashboard(projectId, scheduledMaintenanceId)).toString()}) to **${scheduledEventStateTimeline.scheduledMaintenanceState.name}**`.toString(),
              /*
               * The feed only: a side effect of the state change the
               * channel was told of already.
               */
              workspaceNotification: {
                sendWorkspaceNotification: false,
              },
            },
          );
        } else {
          logger.debug(
            `No subscribers were notified for scheduled maintenance state change. All status pages either hide maintenance events or had no matching subscribers.`,
          );

          const scheduledMaintenanceNumber: string =
            event.scheduledMaintenanceNumberWithPrefix ||
            event.scheduledMaintenanceNumber?.toString() ||
            " - ";
          const projectId: ObjectID = event.projectId!;
          const scheduledMaintenanceId: ObjectID = event.id!;

          await ScheduledMaintenanceFeedService.createScheduledMaintenanceFeedItem(
            {
              scheduledMaintenanceId: event.id!,
              projectId: event.projectId!,
              scheduledMaintenanceFeedEventType:
                ScheduledMaintenanceFeedEventType.SubscriberNotificationSent,
              displayColor: Yellow500,
              feedInfoInMarkdown:
                mdText`📧 **No notification sent to subscribers** for the state change of [Scheduled Maintenance ${scheduledMaintenanceNumber}](${(await ScheduledMaintenanceService.getScheduledMaintenanceLinkInDashboard(projectId, scheduledMaintenanceId)).toString()}) to **${scheduledEventStateTimeline.scheduledMaintenanceState.name}**`.toString(),
              moreInformationInMarkdown:
                "Subscriber notifications were skipped because all associated status pages either do not send notifications to their subscribers, hide maintenance events, or had no matching subscribers.",
              workspaceNotification: {
                sendWorkspaceNotification: false,
              },
            },
          );
        }

        const settledStatus: StatusPageSubscriberNotificationStatus =
          notificationState.sentToAtLeastOneSubscriber
            ? StatusPageSubscriberNotificationStatus.Success
            : StatusPageSubscriberNotificationStatus.Skipped;

        await ScheduledMaintenanceStateTimelineService.updateOneById({
          id: scheduledEventStateTimeline.id!,
          data: {
            subscriberNotificationStatus: settledStatus,
            subscriberNotificationStatusMessage:
              notificationState.sentToAtLeastOneSubscriber
                ? "Notifications sent successfully to all subscribers"
                : "Not sent to any subscriber. All associated status pages either do not send notifications to their subscribers, hide maintenance events, or had no matching subscribers.",
          },
          props: {
            isRoot: true,
            ignoreHooks: true,
          },
        });
      } catch (err) {
        logger.error(
          `Error sending notification for scheduled maintenance state timeline ${scheduledEventStateTimeline.id}: ${err}`,
        );

        // Set status to Failed with error reason
        await ScheduledMaintenanceStateTimelineService.updateOneById({
          id: scheduledEventStateTimeline.id!,
          data: {
            subscriberNotificationStatus:
              StatusPageSubscriberNotificationStatus.Failed,
            subscriberNotificationStatusMessage: (err as Error).message,
          },
          props: {
            isRoot: true,
            ignoreHooks: true,
          },
        });
      }
    }
  },
);
