import RunCron from "../../Utils/Cron";
import Hostname from "Common/Types/API/Hostname";
import Protocol from "Common/Types/API/Protocol";
import URL from "Common/Types/API/URL";
import OneUptimeDate from "Common/Types/Date";
import Dictionary from "Common/Types/Dictionary";
import EmailTemplateType from "Common/Types/Email/EmailTemplateType";
import SMS from "Common/Types/SMS/SMS";
import { EVERY_MINUTE } from "Common/Utils/CronTime";
import DatabaseConfig from "Common/Server/DatabaseConfig";
import MailService from "Common/Server/Services/MailService";
import ProjectCallSMSConfigService from "Common/Server/Services/ProjectCallSMSConfigService";
import CallAndSmsProviderResolver from "Common/Types/CallAndSMS/CallAndSmsProviderResolver";
import { TwilioMessageKind } from "Common/Utils/Project/TwilioAccount";
import ProjectSMTPConfigService from "Common/Server/Services/ProjectSmtpConfigService";
import SmsService from "Common/Server/Services/SmsService";
import StatusPageAnnouncementService from "Common/Server/Services/StatusPageAnnouncementService";
import StatusPageService, {
  Service as StatusPageServiceType,
} from "Common/Server/Services/StatusPageService";
import StatusPageSubscriberService from "Common/Server/Services/StatusPageSubscriberService";
import QueryHelper from "Common/Server/Types/Database/QueryHelper";
import Select from "Common/Server/Types/Database/Select";
import Markdown, { MarkdownContentType } from "Common/Server/Types/Markdown";
import logger, { EXTERNAL_FAULT } from "Common/Server/Utils/Logger";
import ObjectID from "Common/Types/ObjectID";
import StatusPage from "Common/Models/DatabaseModels/StatusPage";
import StatusPageAnnouncement from "Common/Models/DatabaseModels/StatusPageAnnouncement";
import StatusPageResource from "Common/Models/DatabaseModels/StatusPageResource";
import StatusPageSubscriber from "Common/Models/DatabaseModels/StatusPageSubscriber";
import AffectedStatusPageResources from "Common/Server/Utils/StatusPage/AffectedStatusPageResources";
import BlockedProjectStatusPages from "Common/Server/Utils/StatusPage/BlockedProjectStatusPages";
import SubscriberNotificationFanOut from "Common/Server/Utils/StatusPage/SubscriberNotificationFanOut";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import StatusPageEventType from "Common/Types/StatusPage/StatusPageEventType";
import StatusPageSubscriberNotificationStatus from "Common/Types/StatusPage/StatusPageSubscriberNotificationStatus";
import { STATUS_PAGE_OF_BLOCKED_PROJECT_SENDS_NOTHING_MESSAGE } from "Common/Types/StatusPage/StatusPageProjectBlock";
import SlackUtil from "Common/Server/Utils/Workspace/Slack/Slack";
import MicrosoftTeamsUtil from "Common/Server/Utils/Workspace/MicrosoftTeams/MicrosoftTeams";
import StatusPageSubscriberWebhookUtil from "Common/Server/Utils/StatusPageSubscriberWebhook";
import StatusPageResourceUtil from "Common/Server/Utils/StatusPageResource";
import StatusPageSubscriberNotificationTemplateService, {
  Service as StatusPageSubscriberNotificationTemplateServiceClass,
  SubscriberNotificationEmailBodyTemplateVariables,
} from "Common/Server/Services/StatusPageSubscriberNotificationTemplateService";
import SafeHtml from "Common/Types/SafeHtml";
import StatusPageSubscriberNotificationTemplate from "Common/Models/DatabaseModels/StatusPageSubscriberNotificationTemplate";
import StatusPageSubscriberNotificationEventType from "Common/Types/StatusPage/StatusPageSubscriberNotificationEventType";
import StatusPageSubscriberNotificationMethod from "Common/Types/StatusPage/StatusPageSubscriberNotificationMethod";
import SubscriberNotificationTrigger from "Common/Types/StatusPage/SubscriberNotificationTrigger";
import SubscriberUpdateNotification from "Common/Types/StatusPage/SubscriberUpdateNotification";
import AnnouncementUpdateNotification, {
  AnnouncementUpdateNotSentReason,
} from "Common/Types/StatusPage/AnnouncementUpdateNotification";
import QueryDeepPartialEntity from "Common/Types/Database/PartialEntity";
import StatusPageEmailLogo from "Common/Server/Utils/StatusPage/StatusPageEmailLogo";
import SubscriberMarkdownTemplateValues from "Common/Server/Utils/StatusPage/SubscriberMarkdownTemplateValues";
import FeedMarkdown, { mdText } from "Common/Utils/Markdown/FeedMarkdown";
import { isSendingSubscriberNotifications } from "Common/Types/StatusPage/SubscriberNotificationsSwitch";
import SubscriberLanguage from "Common/Server/Utils/StatusPage/SubscriberLanguage";
import SubscriberMessageText, {
  SubscriberChatText,
} from "Common/Server/Utils/StatusPage/SubscriberMessageText";
import { writeInLanguage } from "Common/Server/Utils/ServerTranslation";
import { DEFAULT_READER_LANGUAGE } from "Common/Types/ReaderLanguage";
import { translationKey, Translator } from "Common/Types/Translator";

/*
 * Two jobs share this send path: one tells subscribers about a new
 * announcement, the other about an edit to one whose editor asked for it.
 * They differ only in the wording below and in which status columns they
 * track, so an announcement's "posted" and "updated" notifications can never
 * disagree about who is notified or how.
 */
interface AnnouncementNotificationCopy {
  templateEventType: StatusPageSubscriberNotificationEventType;
  emailTemplateType: EmailTemplateType;
  // The email's subject, {{title}} the announcement's title.
  emailSubject: string;
  // How the text message starts.
  smsHeadline: string;
  // The heading of the Slack and Teams messages, after their emoji.
  chatHeading: string;
  webhookEventType: string;
  successMessage: string;
}

const NOTIFICATION_COPY: Record<
  SubscriberNotificationTrigger,
  AnnouncementNotificationCopy
> = {
  [SubscriberNotificationTrigger.Created]: {
    templateEventType:
      StatusPageSubscriberNotificationEventType.SubscriberAnnouncementCreated,
    emailTemplateType: EmailTemplateType.SubscriberAnnouncementCreated,
    emailSubject: translationKey("[Announcement] {{title}}"),
    smsHeadline: translationKey(
      "Announcement {{title}} on {{statusPageName}}.",
    ),
    chatHeading: translationKey("Announcement - {{title}}"),
    webhookEventType: "AnnouncementCreated",
    successMessage: "Notifications sent successfully to all subscribers",
  },
  [SubscriberNotificationTrigger.Updated]: {
    templateEventType:
      StatusPageSubscriberNotificationEventType.SubscriberAnnouncementUpdated,
    emailTemplateType: EmailTemplateType.SubscriberAnnouncementUpdated,
    emailSubject: translationKey("[Announcement Updated] {{title}}"),
    smsHeadline: translationKey(
      "Announcement updated: {{title}} on {{statusPageName}}.",
    ),
    chatHeading: translationKey("Announcement Updated - {{title}}"),
    webhookEventType: "AnnouncementUpdated",
    successMessage: SubscriberUpdateNotification.sentMessage,
  },
};

const NO_MATCHING_SUBSCRIBERS_MESSAGE: string =
  "No matching subscribers found. All associated status pages either do not send notifications to their subscribers, hide announcements, or had no matching subscribers.";

const setNotificationStatus: (data: {
  announcementId: ObjectID;
  trigger: SubscriberNotificationTrigger;
  status: StatusPageSubscriberNotificationStatus;
  message?: string | undefined;
}) => Promise<void> = async (data: {
  announcementId: ObjectID;
  trigger: SubscriberNotificationTrigger;
  status: StatusPageSubscriberNotificationStatus;
  message?: string | undefined;
}): Promise<void> => {
  const message: string | undefined = data.message;

  const updateData: QueryDeepPartialEntity<StatusPageAnnouncement> =
    data.trigger === SubscriberNotificationTrigger.Updated
      ? {
          subscriberNotificationStatusOnAnnouncementUpdated: data.status,
          ...(message !== undefined
            ? {
                subscriberNotificationStatusMessageOnAnnouncementUpdated:
                  message,
              }
            : {}),
        }
      : {
          subscriberNotificationStatus: data.status,
          ...(message !== undefined
            ? { subscriberNotificationStatusMessage: message }
            : {}),
        };

  await StatusPageAnnouncementService.updateOneById({
    id: data.announcementId,
    data: updateData,
    props: {
      isRoot: true,
      ignoreHooks: true,
    },
  });
};

const ANNOUNCEMENT_SELECT: Select<StatusPageAnnouncement> = {
  _id: true,
  // Asked whether it is blocked when no status page is left to send from.
  projectId: true,
  title: true,
  description: true,
  statusPages: {
    _id: true,
  },
  monitors: {
    _id: true,
  },
  showAnnouncementAt: true,
};

const notifySubscribersOfAnnouncement: (data: {
  announcement: StatusPageAnnouncement;
  trigger: SubscriberNotificationTrigger;
  host: Hostname;
  httpProtocol: Protocol;
  deadline?: JobDeadline | undefined;
}) => Promise<void> = async (data: {
  announcement: StatusPageAnnouncement;
  trigger: SubscriberNotificationTrigger;
  host: Hostname;
  httpProtocol: Protocol;
  deadline?: JobDeadline | undefined;
}): Promise<void> => {
  const { announcement, trigger, host, httpProtocol, deadline } = data;
  const copy: AnnouncementNotificationCopy = NOTIFICATION_COPY[trigger];

  logger.debug(
    `Processing ${trigger} notification for announcement ${announcement.id} with ${announcement.statusPages?.length || 0} status page(s).`,
  );

  if (!announcement.statusPages) {
    logger.debug(
      `Announcement ${announcement.id} has no status pages; marking as Skipped.`,
    );
    await setNotificationStatus({
      announcementId: announcement.id!,
      trigger: trigger,
      status: StatusPageSubscriberNotificationStatus.Skipped,
      message:
        "No status pages attached to this announcement. Skipping notifications.",
    });
    return;
  }

  const statusPages: Array<StatusPage> =
    await StatusPageSubscriberService.getStatusPagesToSendNotification(
      announcement.statusPages.map((sp: StatusPage) => {
        return sp.id!;
      }),
    );

  /*
   * The pages of a blocked project send nothing, and are left out of the
   * pages to send from. Say so, rather than that no subscriber matched.
   */
  if (
    statusPages.length === 0 &&
    (await BlockedProjectStatusPages.isProjectBlocked(announcement.projectId))
  ) {
    logger.debug(
      `Announcement ${announcement.id} is in a blocked project; marking as Skipped.`,
    );
    await setNotificationStatus({
      announcementId: announcement.id!,
      trigger: trigger,
      status: StatusPageSubscriberNotificationStatus.Skipped,
      message: STATUS_PAGE_OF_BLOCKED_PROJECT_SENDS_NOTHING_MESSAGE,
    });
    return;
  }

  await setNotificationStatus({
    announcementId: announcement.id!,
    trigger: trigger,
    status: StatusPageSubscriberNotificationStatus.InProgress,
  });
  logger.debug(
    `Announcement ${announcement.id} ${trigger} notification status set to InProgress.`,
  );

  try {
    /*
     * Pre-compute markdown conversions for announcement.description once
     * per announcement. These values do not vary per status page or per
     * subscriber, so memoizing here avoids N redundant markdown parses
     * during fan-out (the HTML version was previously recomputed inside
     * the per-subscriber loop).
     */
    const announcementDescriptionHtml: string = await Markdown.convertToHTML(
      announcement.description || "",
      MarkdownContentType.Email,
    );
    const announcementDescriptionPlainText: string =
      Markdown.convertToPlainText(announcement.description || "");

    /*
     * The resources the announcement affects on each status page: its
     * monitors, and the monitor groups that hold them. A subscriber who
     * picked a monitor group hears about an announcement on any monitor in
     * it, as one who picked the monitor does. Looked up once for all of its
     * pages; an announcement that names no monitor affects no resource.
     */
    const statusPageToResources: Dictionary<Array<StatusPageResource>> =
      await AffectedStatusPageResources.findForMonitors({
        monitors: announcement.monitors || [],
        statusPages: statusPages,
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

    if (announcement.monitors && announcement.monitors.length > 0) {
      logger.debug(
        `Announcement ${announcement.id} has ${announcement.monitors.length} monitor(s) specified. Filtering subscribers by affected resources.`,
      );
    } else {
      logger.debug(
        `Announcement ${announcement.id} has no monitors specified. All subscribers will be notified.`,
      );
    }

    const notificationState: {
      sentToAtLeastOneSubscriber: boolean;
      stoppedAtDeadline: boolean;
    } = {
      sentToAtLeastOneSubscriber: false,
      stoppedAtDeadline: false,
    };

    for (const statuspage of statusPages) {
      try {
        if (!statuspage.id) {
          logger.debug("Encountered a status page without an id; skipping.");
          continue;
        }

        // The page sends its subscribers nothing (Send Notifications to Subscribers off).
        if (!isSendingSubscriberNotifications(statuspage)) {
          logger.debug(
            `Status page ${statuspage.id} does not send notifications to its subscribers; skipping.`,
          );
          continue;
        }

        if (!statuspage.showAnnouncementsOnStatusPage) {
          logger.debug(
            `Status page ${statuspage.id} is configured to hide announcements; skipping notifications.`,
          );
          continue; // Do not send notification to subscribers if incidents are not visible on status page.
        }

        const statusPageURL: string = await StatusPageService.getStatusPageURL(
          statuspage.id,
        );
        const statusPageName: string =
          statuspage.pageTitle || statuspage.name || "Status Page";

        const announcementDetailsUrl: string =
          announcement.id && statusPageURL
            ? URL.fromString(statusPageURL)
                .addRoute(`/announcements/${announcement.id.toString()}`)
                .toString()
            : statusPageURL;

        // Fetch custom templates for this status page
        const [emailTemplate, smsTemplate, slackTemplate, teamsTemplate]: [
          StatusPageSubscriberNotificationTemplate | null,
          StatusPageSubscriberNotificationTemplate | null,
          StatusPageSubscriberNotificationTemplate | null,
          StatusPageSubscriberNotificationTemplate | null,
        ] = await Promise.all([
          StatusPageSubscriberNotificationTemplateService.getTemplateForStatusPage(
            {
              statusPageId: statuspage.id!,
              eventType: copy.templateEventType,
              notificationMethod: StatusPageSubscriberNotificationMethod.Email,
            },
          ),
          StatusPageSubscriberNotificationTemplateService.getTemplateForStatusPage(
            {
              statusPageId: statuspage.id!,
              eventType: copy.templateEventType,
              notificationMethod: StatusPageSubscriberNotificationMethod.SMS,
            },
          ),
          StatusPageSubscriberNotificationTemplateService.getTemplateForStatusPage(
            {
              statusPageId: statuspage.id!,
              eventType: copy.templateEventType,
              notificationMethod: StatusPageSubscriberNotificationMethod.Slack,
            },
          ),
          StatusPageSubscriberNotificationTemplateService.getTemplateForStatusPage(
            {
              statusPageId: statuspage.id!,
              eventType: copy.templateEventType,
              notificationMethod:
                StatusPageSubscriberNotificationMethod.MicrosoftTeams,
            },
          ),
        ]);

        logger.debug(
          `Fanning out announcement ${announcement.id} notifications for status page ${statuspage.id} (${statusPageName}).`,
        );

        // The announcement's resources on this page, if it names monitors.
        const statusPageResources: Array<StatusPageResource> =
          statusPageToResources[statuspage._id!] || [];

        logger.debug(
          `Found ${statusPageResources.length} status page resource(s) for announcement ${announcement.id} on status page ${statuspage.id}.`,
        );

        /*
         * Variables for this status page's custom templates, built once so
         * every channel offers the same set. resourcesAffected lists only the
         * announcement's resources on this page, and is empty when the
         * announcement is not scoped to any resources.
         *
         * Each channel gets the description and the resource list in the
         * format it renders. The email body is sent as HTML, so it gets
         * both as HTML. SMS and the email subject are plain text. Slack and
         * Teams render the description's Markdown as written, and show
         * "<br/>" literally, so they get the plain-text resource list.
         *
         * The shared values are plain text: the email body escapes them
         * (compileEmailBodyTemplate), and only the values wrapped in SafeHtml
         * go into it as HTML.
         */
        const resourcesAffectedHtml: string =
          StatusPageResourceUtil.getResourcesGroupedByGroupName(
            statusPageResources,
          );
        const resourcesAffectedPlainText: string =
          StatusPageResourceUtil.getResourcesGroupedByGroupNameAsPlainText(
            statusPageResources,
          );

        const templateVariables: Record<string, string> = {
          statusPageName: statusPageName,
          statusPageUrl: statusPageURL,
          detailsUrl: announcementDetailsUrl,
          announcementTitle: announcement.title || "",
        };

        const emailBodyTemplateVariables: SubscriberNotificationEmailBodyTemplateVariables =
          {
            ...templateVariables,
            resourcesAffected: SafeHtml.fromTrustedHtml(resourcesAffectedHtml),
            announcementDescription: SafeHtml.fromTrustedHtml(
              announcementDescriptionHtml,
            ),
          };

        const plainTextTemplateVariables: Record<string, string> = {
          ...templateVariables,
          resourcesAffected: resourcesAffectedPlainText,
          announcementDescription: announcementDescriptionPlainText,
        };

        /*
         * A custom Slack or Teams message is Markdown: every plain value -
         * the title, the status page's name, the resource list - is escaped,
         * so it reads as typed and cannot become a link, an image, raw HTML
         * or a chat mention wherever the template places it
         * (SubscriberMarkdownTemplateValues). The addresses are OneUptime's
         * own; the description stays the Markdown it was written as.
         */
        const markdownTemplateVariables: Record<string, string> = {
          ...SubscriberMarkdownTemplateValues.fromPlainValues({
            ...templateVariables,
            resourcesAffected: resourcesAffectedPlainText,
          }),
          announcementDescription: announcement.description || "",
        };

        // Send notifications to subscribers in keyset-paginated batches at bounded concurrency.
        const fanOutResult: {
          processedCount: number;
          stoppedAtDeadline: boolean;
        } = await SubscriberNotificationFanOut.forEachSubscriberPaginated({
          statusPageId: statuspage.id!,
          deadline: deadline,
          cursorKey: `announcement:${trigger}:${announcement.id?.toString() || ""}:${statuspage.id!.toString()}`,
          handler: async (subscriber: StatusPageSubscriber): Promise<void> => {
            try {
              if (!subscriber._id) {
                logger.debug(
                  "Encountered a subscriber without an _id; skipping.",
                );
                return;
              }

              const shouldNotifySubscriber: boolean =
                StatusPageSubscriberService.shouldSendNotification({
                  subscriber: subscriber,
                  statusPageResources: statusPageResources, // Use status page resources from monitors (if any)
                  statusPage: statuspage,
                  eventType: StatusPageEventType.Announcement,
                });

              if (!shouldNotifySubscriber) {
                logger.debug(
                  `Skipping subscriber ${subscriber._id} for announcement ${announcement.id} based on preferences or filters.`,
                );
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

              // The default Slack and Teams message, in the subscriber's language.
              const getChatMessage: () => string = (): string => {
                return writeInLanguage(
                  language,
                  (translator: Translator): string => {
                    return mdText`## 📢 ${translator.translateTemplate(copy.chatHeading, { title: announcement.title || "" })}

${SubscriberMessageText.chatLine(translator, SubscriberChatText.description, FeedMarkdown.asMarkdown(announcement.description || ""))}

${SubscriberMessageText.chatLinks(translator, { statusPageUrl: statusPageURL, unsubscribeUrl: unsubscribeUrl })}`.toString();
                  },
                );
              };

              logger.debug(
                `Prepared unsubscribe link for subscriber ${subscriber._id} for announcement ${announcement.id}.`,
              );

              const subscriberEmailBodyTemplateVariables: SubscriberNotificationEmailBodyTemplateVariables =
                {
                  ...emailBodyTemplateVariables,
                  unsubscribeUrl: unsubscribeUrl,
                };
              const subscriberPlainTextTemplateVariables: Dictionary<string> = {
                ...plainTextTemplateVariables,
                unsubscribeUrl: unsubscribeUrl,
              };
              const subscriberMarkdownTemplateVariables: Dictionary<string> = {
                ...markdownTemplateVariables,
                unsubscribeUrl: unsubscribeUrl,
              };

              if (subscriber.subscriberPhone) {
                const phoneStr: string = subscriber.subscriberPhone.toString();
                const phoneMasked: string = `${phoneStr.slice(0, 2)}******${phoneStr.slice(-2)}`;
                logger.debug(
                  `Queueing SMS notification to subscriber ${subscriber._id} at ${phoneMasked} for announcement ${announcement.id}.`,
                );

                // Build SMS message - use custom template if available and custom Twilio is configured
                let smsMessage: string;
                if (smsTemplate?.templateBody && statuspage.callSmsConfig) {
                  // SMS is plain text (no HTML/Markdown).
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
                          translator.translateTemplate(copy.smsHeadline, {
                            title: announcement.title || "",
                            statusPageName: statusPageName,
                          }),
                        ],
                        detailsUrl: announcementDetailsUrl,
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
                    statusPageAnnouncementId: announcement.id!,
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
                logger.debug(
                  `Queueing Slack notification to subscriber ${subscriber._id} for announcement ${announcement.id}.`,
                );

                // Build Slack message - use custom template if available
                let slackMessage: string;
                if (slackTemplate?.templateBody) {
                  // Slack gets the raw markdown description.
                  slackMessage =
                    StatusPageSubscriberNotificationTemplateServiceClass.compileTemplate(
                      slackTemplate.templateBody,
                      subscriberMarkdownTemplateVariables,
                    );
                } else {
                  // OneUptime's own words, in the subscriber's language.
                  slackMessage = getChatMessage();
                }

                // send Slack notification here.
                deliveries.push(
                  SlackUtil.sendMessageToChannelViaIncomingWebhook({
                    url: subscriber.slackIncomingWebhookUrl,
                    text: SlackUtil.convertMarkdownToSlackRichText(
                      slackMessage,
                    ),
                  }).catch((err: Error) => {
                    logger.error(err, EXTERNAL_FAULT);
                  }),
                );
              }

              if (subscriber.microsoftTeamsIncomingWebhookUrl) {
                logger.debug(
                  `Queueing Microsoft Teams notification to subscriber ${subscriber._id} for announcement ${announcement.id}.`,
                );

                // Build Teams message - use custom template if available
                let teamsMessage: string;
                if (teamsTemplate?.templateBody) {
                  // Teams gets the raw markdown description.
                  teamsMessage =
                    StatusPageSubscriberNotificationTemplateServiceClass.compileTemplate(
                      teamsTemplate.templateBody,
                      subscriberMarkdownTemplateVariables,
                    );
                } else {
                  // OneUptime's own words, in the subscriber's language.
                  teamsMessage = getChatMessage();
                }

                // send Teams notification here.
                deliveries.push(
                  MicrosoftTeamsUtil.sendMessageToChannelViaIncomingWebhook({
                    url: subscriber.microsoftTeamsIncomingWebhookUrl,
                    text: teamsMessage,
                  }).catch((err: Error) => {
                    logger.error(err, EXTERNAL_FAULT);
                  }),
                );
              }

              if (subscriber.subscriberWebhook) {
                logger.debug(
                  `Queueing webhook notification to subscriber ${subscriber._id} for announcement ${announcement.id}.`,
                );

                deliveries.push(
                  StatusPageSubscriberWebhookUtil.sendWebhookNotification({
                    webhookUrl: subscriber.subscriberWebhook,
                    isAddedByTeam: subscriber.isAddedByTeam,
                    payload: {
                      eventType: copy.webhookEventType,
                      statusPageId: statuspage.id!.toString(),
                      statusPageName: statusPageName,
                      statusPageUrl: statusPageURL,
                      unsubscribeUrl: unsubscribeUrl,
                      data: {
                        announcementId: announcement.id?.toString() || "",
                        announcementTitle: announcement.title || "",
                        announcementDescription: announcement.description || "",
                        detailsUrl: announcementDetailsUrl,
                      },
                    },
                  }).catch((err: Error) => {
                    logger.error(err, EXTERNAL_FAULT);
                  }),
                );
              }

              if (subscriber.subscriberEmail) {
                // send email here.
                logger.debug(
                  `Queueing email notification to subscriber ${subscriber._id} at ${subscriber.subscriberEmail} for announcement ${announcement.id}.`,
                );

                /*
                 * Prepare email content - use custom template if available.
                 * announcementDescriptionHtml is memoized at the per-announcement
                 * scope above; reusing it here.
                 */
                let emailSubject: string = writeInLanguage(
                  language,
                  (translator: Translator): string => {
                    return translator.translateTemplate(copy.emailSubject, {
                      title: announcement.title || "",
                    });
                  },
                );

                if (emailTemplate?.templateBody && statuspage.smtpConfig) {
                  // Use custom template with BlankTemplate only when custom SMTP is configured
                  const customEmailBody: string =
                    StatusPageSubscriberNotificationTemplateServiceClass.compileEmailBodyTemplate(
                      emailTemplate.templateBody,
                      subscriberEmailBodyTemplateVariables,
                    );

                  // Use custom subject if provided. A subject is plain text.
                  if (emailTemplate.emailSubject) {
                    emailSubject =
                      StatusPageSubscriberNotificationTemplateServiceClass.compileTemplate(
                        emailTemplate.emailSubject,
                        subscriberPlainTextTemplateVariables,
                      );
                  }

                  deliveries.push(
                    MailService.sendMail(
                      {
                        toEmail: subscriber.subscriberEmail,
                        templateType: EmailTemplateType.BlankTemplate,
                        vars: {
                          body: customEmailBody,
                        },
                        subject: emailSubject,
                        isSubjectLiteral: true,
                      },
                      {
                        mailServer: ProjectSMTPConfigService.toEmailServer(
                          statuspage.smtpConfig,
                        ),
                        projectId: statuspage.projectId,
                        statusPageId: statuspage.id!,
                        statusPageAnnouncementId: announcement.id!,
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
                        templateType: copy.emailTemplateType,
                        vars: {
                          statusPageName: statusPageName,
                          statusPageUrl: statusPageURL,
                          detailsUrl: announcementDetailsUrl,
                          logoUrl: StatusPageEmailLogo.getLogoUrl({
                            statusPage: statuspage,
                            host: host,
                            httpProtocol: httpProtocol,
                          }),
                          isPublicStatusPage: statuspage.isPublicStatusPage
                            ? "true"
                            : "false",
                          announcementTitle: announcement.title || "",
                          announcementDescription: announcementDescriptionHtml,
                          subscriberEmailNotificationFooterText:
                            StatusPageServiceType.getSubscriberEmailFooterText(
                              statuspage,
                            ),
                          unsubscribeUrl: unsubscribeUrl,
                        },
                        subject: emailSubject,
                        isSubjectLiteral: true,
                        // The template's own words, in the subscriber's language.
                        ...(language !== DEFAULT_READER_LANGUAGE
                          ? { language: language }
                          : {}),
                      },
                      {
                        mailServer: ProjectSMTPConfigService.toEmailServer(
                          statuspage.smtpConfig,
                        ),
                        projectId: statuspage.projectId,
                        statusPageId: statuspage.id!,
                        statusPageAnnouncementId: announcement.id!,
                      },
                    ).catch((err: Error) => {
                      logger.error(err, EXTERNAL_FAULT);
                    }),
                  );
                }
                logger.debug(
                  `Email notification queued for subscriber ${subscriber._id} for announcement ${announcement.id}.`,
                );
              }

              await Promise.all(deliveries);
            } catch (err) {
              logger.error(err);
            }
          },
        });

        if (fanOutResult.stoppedAtDeadline) {
          notificationState.stoppedAtDeadline = true;
          break;
        }
      } catch (err) {
        logger.error(err);
      }
    }

    if (notificationState.stoppedAtDeadline) {
      await setNotificationStatus({
        announcementId: announcement.id!,
        trigger: trigger,
        status: StatusPageSubscriberNotificationStatus.Pending,
        message:
          "Subscriber notification fan-out paused at job deadline and will resume from checkpoint on the next run.",
      });
      return;
    }

    if (notificationState.sentToAtLeastOneSubscriber) {
      logger.debug(
        `Notifications sent to subscribers for announcement ${announcement.id}.`,
      );
    } else {
      logger.debug(
        `No subscribers were notified for announcement ${announcement.id}. All status pages either do not send notifications to their subscribers, hide announcements, or had no matching subscribers.`,
      );
    }

    const settledStatus: StatusPageSubscriberNotificationStatus =
      notificationState.sentToAtLeastOneSubscriber
        ? StatusPageSubscriberNotificationStatus.Success
        : StatusPageSubscriberNotificationStatus.Skipped;

    await setNotificationStatus({
      announcementId: announcement.id!,
      trigger: trigger,
      status: settledStatus,
      message: notificationState.sentToAtLeastOneSubscriber
        ? copy.successMessage
        : NO_MATCHING_SUBSCRIBERS_MESSAGE,
    });
    logger.debug(
      `Announcement ${announcement.id} ${trigger} notification marked as ${settledStatus}.`,
    );
  } catch (err) {
    // If there was an error, mark as failed
    logger.error(err);
    await setNotificationStatus({
      announcementId: announcement.id!,
      trigger: trigger,
      status: StatusPageSubscriberNotificationStatus.Failed,
      message: err instanceof Error ? err.message : String(err),
    });
  }
};

RunCron(
  "Announcement:SendNotificationToSubscribers",
  { schedule: EVERY_MINUTE, runOnStartup: false },
  async (deadline: JobDeadline = JobDeadline.none()) => {
    // First, mark announcements as Skipped if they should not be notified
    const announcementsToSkip: Array<StatusPageAnnouncement> =
      await StatusPageAnnouncementService.findAllBy({
        query: {
          subscriberNotificationStatus:
            StatusPageSubscriberNotificationStatus.Pending,
          shouldStatusPageSubscribersBeNotified: false,
          showAnnouncementAt: QueryHelper.lessThan(
            OneUptimeDate.getCurrentDate(),
          ),
        },
        props: {
          isRoot: true,
        },
        skip: 0,
        select: {
          _id: true,
        },
      });

    logger.debug(
      `Found ${announcementsToSkip.length} announcements to mark as Skipped (subscribers should not be notified).`,
    );

    for (const announcement of announcementsToSkip) {
      logger.debug(
        `Marking announcement ${announcement.id} as Skipped for subscriber notifications.`,
      );
      await setNotificationStatus({
        announcementId: announcement.id!,
        trigger: SubscriberNotificationTrigger.Created,
        status: StatusPageSubscriberNotificationStatus.Skipped,
        message:
          "Notifications skipped as subscribers are not to be notified for this announcement.",
      });
      logger.debug(`Announcement ${announcement.id} marked as Skipped.`);
    }

    // get all scheduled events of all the projects.
    const announcements: Array<StatusPageAnnouncement> =
      await StatusPageAnnouncementService.findAllBy({
        query: {
          subscriberNotificationStatus:
            StatusPageSubscriberNotificationStatus.Pending,
          shouldStatusPageSubscribersBeNotified: true,
          showAnnouncementAt: QueryHelper.lessThan(
            OneUptimeDate.getCurrentDate(),
          ),
        },
        props: {
          isRoot: true,
        },
        skip: 0,
        select: ANNOUNCEMENT_SELECT,
      });

    logger.debug(
      `Found ${announcements.length} announcements to notify subscribers for.`,
    );

    const host: Hostname = await DatabaseConfig.getHost();
    const httpProtocol: Protocol = await DatabaseConfig.getHttpProtocol();
    logger.debug(
      `Database host resolved as ${host.toString()} with protocol ${httpProtocol.toString()}.`,
    );

    for (const announcement of announcements) {
      if (deadline.hasPassed()) {
        break;
      }

      await notifySubscribersOfAnnouncement({
        announcement: announcement,
        trigger: SubscriberNotificationTrigger.Created,
        host: host,
        httpProtocol: httpProtocol,
        deadline: deadline,
      });
    }
  },
);

/*
 * Sends the notification an editor asked for when they updated an
 * announcement (see SubscriberUpdateNotification). The status column is set
 * to Pending by StatusPageAnnouncementService when the edit carries that
 * request, and by the dashboard's retry button.
 */
RunCron(
  "Announcement:SendUpdateNotificationToSubscribers",
  { schedule: EVERY_MINUTE, runOnStartup: false },
  async (deadline: JobDeadline = JobDeadline.none()) => {
    const announcements: Array<StatusPageAnnouncement> =
      await StatusPageAnnouncementService.findAllBy({
        query: {
          subscriberNotificationStatusOnAnnouncementUpdated:
            StatusPageSubscriberNotificationStatus.Pending,
        },
        props: {
          isRoot: true,
        },
        skip: 0,
        select: {
          ...ANNOUNCEMENT_SELECT,
          subscriberNotificationStatus: true,
        },
      });

    logger.debug(
      `Found ${announcements.length} updated announcement(s) to notify subscribers about.`,
    );

    if (announcements.length === 0) {
      return;
    }

    const host: Hostname = await DatabaseConfig.getHost();
    const httpProtocol: Protocol = await DatabaseConfig.getHttpProtocol();

    for (const announcement of announcements) {
      try {
        /*
         * The announcement's notification is being sent right now, with the
         * announcement as it was read before this edit. Left Pending,
         * untouched: a later run sends the update once that has settled
         * (SubscriberUpdateNotification).
         */
        if (
          SubscriberUpdateNotification.isOriginalNotificationBeingSent(
            announcement.subscriberNotificationStatus,
          )
        ) {
          logger.debug(
            `Announcement ${announcement.id}'s notification is being sent; its update notification waits for it.`,
          );
          continue;
        }

        /*
         * Skipped for the announcement's own state, by the rule its Edit
         * says it by (AnnouncementUpdateNotification, #9921): its own
         * notification has not gone out yet, and carries the edit; or it
         * is scheduled for later, on no status page yet, so there is
         * nothing for an "updated" message to point at.
         */
        const notSentReason: AnnouncementUpdateNotSentReason | null =
          AnnouncementUpdateNotification.getNotSentReason({
            originalStatus: announcement.subscriberNotificationStatus,
            showAnnouncementAt: announcement.showAnnouncementAt,
          });

        const skipReason: string | null = notSentReason
          ? AnnouncementUpdateNotification.getSkippedMessage(notSentReason)
          : null;

        if (skipReason) {
          logger.debug(
            `Skipping update notification for announcement ${announcement.id}: ${skipReason}`,
          );
          await setNotificationStatus({
            announcementId: announcement.id!,
            trigger: SubscriberNotificationTrigger.Updated,
            status: StatusPageSubscriberNotificationStatus.Skipped,
            message: skipReason,
          });
          continue;
        }

        if (deadline.hasPassed()) {
          break;
        }

        await notifySubscribersOfAnnouncement({
          announcement: announcement,
          trigger: SubscriberNotificationTrigger.Updated,
          host: host,
          httpProtocol: httpProtocol,
          deadline: deadline,
        });
      } catch (err) {
        logger.error(err);
      }
    }
  },
);
