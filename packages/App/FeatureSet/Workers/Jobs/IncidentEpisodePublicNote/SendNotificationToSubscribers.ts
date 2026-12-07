import RunCron from "../../Utils/Cron";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import Hostname from "Common/Types/API/Hostname";
import Protocol from "Common/Types/API/Protocol";
import URL from "Common/Types/API/URL";
import LIMIT_MAX from "Common/Types/Database/LimitMax";
import Dictionary from "Common/Types/Dictionary";
import EmailTemplateType from "Common/Types/Email/EmailTemplateType";
import ObjectID from "Common/Types/ObjectID";
import SMS from "Common/Types/SMS/SMS";
import { EVERY_MINUTE } from "Common/Utils/CronTime";
import DatabaseConfig from "Common/Server/DatabaseConfig";
import IncidentEpisodePublicNoteService from "Common/Server/Services/IncidentEpisodePublicNoteService";
import IncidentEpisodeService from "Common/Server/Services/IncidentEpisodeService";
import MailService from "Common/Server/Services/MailService";
import ProjectCallSMSConfigService from "Common/Server/Services/ProjectCallSMSConfigService";
import CallAndSmsProviderResolver from "Common/Types/CallAndSMS/CallAndSmsProviderResolver";
import { TwilioMessageKind } from "Common/Utils/Project/TwilioAccount";
import ProjectSmtpConfigService from "Common/Server/Services/ProjectSmtpConfigService";
import SmsService from "Common/Server/Services/SmsService";
import StatusPageService, {
  Service as StatusPageServiceType,
} from "Common/Server/Services/StatusPageService";
import StatusPageSubscriberService from "Common/Server/Services/StatusPageSubscriberService";
import Markdown, { MarkdownContentType } from "Common/Server/Types/Markdown";
import EmailColorUtil from "Common/Utils/Email/EmailColorUtil";
import logger, { LogAttributes } from "Common/Server/Utils/Logger";
import IncidentEpisode from "Common/Models/DatabaseModels/IncidentEpisode";
import Incident from "Common/Models/DatabaseModels/Incident";
import IncidentEpisodePublicNote from "Common/Models/DatabaseModels/IncidentEpisodePublicNote";
import StatusPage from "Common/Models/DatabaseModels/StatusPage";
import StatusPageResource from "Common/Models/DatabaseModels/StatusPageResource";
import StatusPageSubscriber from "Common/Models/DatabaseModels/StatusPageSubscriber";
import StatusPageEventType from "Common/Types/StatusPage/StatusPageEventType";
import StatusPageSubscriberNotificationStatus from "Common/Types/StatusPage/StatusPageSubscriberNotificationStatus";
import StatusPageVisibility from "Common/Types/StatusPage/StatusPageVisibility";
import StatusPageSubscriberNotificationTemplateService, {
  Service as StatusPageSubscriberNotificationTemplateServiceClass,
  SubscriberNotificationEmailBodyTemplateVariables,
} from "Common/Server/Services/StatusPageSubscriberNotificationTemplateService";
import SafeHtml from "Common/Types/SafeHtml";
import StatusPageSubscriberNotificationTemplate from "Common/Models/DatabaseModels/StatusPageSubscriberNotificationTemplate";
import StatusPageSubscriberNotificationEventType from "Common/Types/StatusPage/StatusPageSubscriberNotificationEventType";
import StatusPageSubscriberNotificationMethod from "Common/Types/StatusPage/StatusPageSubscriberNotificationMethod";
import IncidentEpisodeFeedService from "Common/Server/Services/IncidentEpisodeFeedService";
import { IncidentEpisodeFeedEventType } from "Common/Models/DatabaseModels/IncidentEpisodeFeed";
import { Blue500, Red500, Yellow500 } from "Common/Types/BrandColors";
import SlackUtil from "Common/Server/Utils/Workspace/Slack/Slack";
import MicrosoftTeamsUtil from "Common/Server/Utils/Workspace/MicrosoftTeams/MicrosoftTeams";
import StatusPageSubscriberWebhookUtil from "Common/Server/Utils/StatusPageSubscriberWebhook";
import StatusPageResourceUtil from "Common/Server/Utils/StatusPageResource";
import IncidentStatusPageScope, {
  ResolvedIncidentStatusPages,
} from "Common/Server/Utils/StatusPage/IncidentStatusPageScope";
import SubscriberNotificationDeliveryRecord, {
  StatusPageDeliverySkipReason,
  SubscriberNotificationRetryScope,
} from "Common/Server/Utils/StatusPage/SubscriberNotificationDeliveryRecord";
import { isSendingSubscriberNotifications } from "Common/Types/StatusPage/SubscriberNotificationsSwitch";
import SubscriberNotificationTiming, {
  SubscriberNotificationRunClock,
  SubscriberNotificationSendWindow,
} from "Common/Server/Utils/StatusPage/SubscriberNotificationTiming";
import SubscriberNotificationClaim from "Common/Server/Utils/StatusPage/SubscriberNotificationClaim";
import SubscriberNotificationRunLimit, {
  SubscriberNotificationProjectSlot,
} from "Common/Server/Utils/StatusPage/SubscriberNotificationRunLimit";
import SubscriberNotificationFanOut from "Common/Server/Utils/StatusPage/SubscriberNotificationFanOut";
import Email from "Common/Types/Email";
import SubscriberNotificationTrigger from "Common/Types/StatusPage/SubscriberNotificationTrigger";
import SubscriberUpdateNotification from "Common/Types/StatusPage/SubscriberUpdateNotification";
import QueryDeepPartialEntity from "Common/Types/Database/PartialEntity";
import StatusPageEmailLogo from "Common/Server/Utils/StatusPage/StatusPageEmailLogo";
import SubscriberMarkdownTemplateValues from "Common/Server/Utils/StatusPage/SubscriberMarkdownTemplateValues";
import FeedMarkdown, { mdText } from "Common/Utils/Markdown/FeedMarkdown";
import SubscriberLanguage from "Common/Server/Utils/StatusPage/SubscriberLanguage";
import SubscriberTemplateValues from "Common/Server/Utils/StatusPage/SubscriberTemplateValues";
import { StateListType } from "Common/Utils/StateOrder";
import SubscriberMessageText, {
  SubscriberChatText,
  SubscriberSmsText,
} from "Common/Server/Utils/StatusPage/SubscriberMessageText";
import { writeInLanguage } from "Common/Server/Utils/ServerTranslation";
import { DEFAULT_READER_LANGUAGE } from "Common/Types/ReaderLanguage";
import { translationKey, Translator } from "Common/Types/Translator";

/*
 * Two jobs share this send path: one tells subscribers about a new public
 * note, the other about an edit to one whose editor asked for it. They differ
 * only in the wording below and in which status columns they track, so the
 * "posted" and "updated" notifications for a note can never disagree about
 * who is notified or how.
 */
interface EpisodeNoteNotificationCopy {
  templateEventType: StatusPageSubscriberNotificationEventType;
  emailTemplateType: EmailTemplateType;
  // The email's subject, {{title}} the episode's title.
  emailSubject: string;
  // A custom template's subject when it has none of its own.
  customTemplateEmailSubject: string;
  smsNoteSentence: string;
  chatNoteSentence: string;
  webhookEventType: string;
  feedSentReason: string;
  feedNotSentSubject: string;
  successMessage: string;
  // The status column a job claims (SubscriberNotificationClaim).
  statusColumn:
    | "subscriberNotificationStatusOnNoteCreated"
    | "subscriberNotificationStatusOnNoteUpdated";
  // The job that sends it, whose per-project slots it takes.
  jobName: string;
}

const NOTIFICATION_COPY: Record<
  SubscriberNotificationTrigger,
  EpisodeNoteNotificationCopy
> = {
  [SubscriberNotificationTrigger.Created]: {
    templateEventType:
      StatusPageSubscriberNotificationEventType.SubscriberEpisodeNoteCreated,
    emailTemplateType: EmailTemplateType.SubscriberEpisodeNoteCreated,
    emailSubject: translationKey("[Update Incident] {{title}}"),
    customTemplateEmailSubject: translationKey("[Incident Update] {{title}}"),
    smsNoteSentence: SubscriberSmsText.notePosted,
    chatNoteSentence: SubscriberChatText.newIncidentNote,
    webhookEventType: "EpisodeNoteCreated",
    feedSentReason: "a public note is added to",
    feedNotSentSubject: "the public note",
    successMessage: "Notifications sent successfully to all subscribers.",
    statusColumn: "subscriberNotificationStatusOnNoteCreated",
    jobName: "IncidentEpisodePublicNote:SendNotificationToSubscribers",
  },
  [SubscriberNotificationTrigger.Updated]: {
    templateEventType:
      StatusPageSubscriberNotificationEventType.SubscriberEpisodeNoteUpdated,
    emailTemplateType: EmailTemplateType.SubscriberEpisodeNoteUpdated,
    emailSubject: translationKey("[Incident Note Updated] {{title}}"),
    customTemplateEmailSubject: translationKey(
      "[Incident Note Updated] {{title}}",
    ),
    smsNoteSentence: SubscriberSmsText.noteUpdated,
    chatNoteSentence: SubscriberChatText.incidentNoteUpdated,
    webhookEventType: "EpisodeNoteUpdated",
    feedSentReason: "a public note was updated on",
    feedNotSentSubject: "the updated public note",
    successMessage: SubscriberUpdateNotification.sentMessage,
    statusColumn: "subscriberNotificationStatusOnNoteUpdated",
    jobName: "IncidentEpisodePublicNote:SendUpdateNotificationToSubscribers",
  },
};

const setNotificationStatus: (data: {
  noteId: ObjectID;
  trigger: SubscriberNotificationTrigger;
  status: StatusPageSubscriberNotificationStatus;
  message?: string | undefined;
}) => Promise<void> = async (data: {
  noteId: ObjectID;
  trigger: SubscriberNotificationTrigger;
  status: StatusPageSubscriberNotificationStatus;
  message?: string | undefined;
}): Promise<void> => {
  const message: string | undefined = data.message;

  const updateData: QueryDeepPartialEntity<IncidentEpisodePublicNote> =
    data.trigger === SubscriberNotificationTrigger.Updated
      ? {
          subscriberNotificationStatusOnNoteUpdated: data.status,
          ...(message !== undefined
            ? { subscriberNotificationStatusMessageOnNoteUpdated: message }
            : {}),
        }
      : {
          subscriberNotificationStatusOnNoteCreated: data.status,
          ...(message !== undefined
            ? { subscriberNotificationStatusMessage: message }
            : {}),
        };

  await IncidentEpisodePublicNoteService.updateOneById({
    id: data.noteId,
    data: updateData,
    props: {
      isRoot: true,
      ignoreHooks: true,
    },
  });
};

/*
 * An update notification the 'posted' notification being claimed covers.
 *
 * Editing a note that has not been announced yet, with 'notify subscribers'
 * ticked, queues an update notification as well. The posted notification
 * then goes out with the edit in it: the claim checks the version it read,
 * and the edit changed it, so the run that claims it has read the note since.
 * The update job skips such an update itself when it sees the posted one
 * still Pending - but it decides from the note as it read it when its run
 * started, and a run can be minutes into its sends before it gets to the
 * note. Were the posted notification claimed, sent and settled in that gap,
 * the update job's own claim would fail on the changed version, and its next
 * run would find the posted one sent and send "a note has been updated" with
 * the text subscribers had just been sent as the new note.
 *
 * So the claim of the posted notification settles, in the same write, an
 * update notification the run read as Pending: Skipped, with the reason the
 * update job gives. Only if it is still Pending, so an update another run has
 * claimed meanwhile is never touched (the posted notification then waits for
 * the next run).
 */
function getUpdateNotificationCoveredByPost(data: {
  note: IncidentEpisodePublicNote;
  trigger: SubscriberNotificationTrigger;
}):
  | {
      data: QueryDeepPartialEntity<IncidentEpisodePublicNote>;
      expected: QueryDeepPartialEntity<IncidentEpisodePublicNote>;
    }
  | undefined {
  if (
    data.trigger !== SubscriberNotificationTrigger.Created ||
    data.note.subscriberNotificationStatusOnNoteUpdated !==
      StatusPageSubscriberNotificationStatus.Pending
  ) {
    return undefined;
  }

  return {
    data: {
      subscriberNotificationStatusOnNoteUpdated:
        StatusPageSubscriberNotificationStatus.Skipped,
      subscriberNotificationStatusMessageOnNoteUpdated:
        SubscriberUpdateNotification.notYetNotifiedMessage,
    },
    expected: {
      subscriberNotificationStatusOnNoteUpdated:
        StatusPageSubscriberNotificationStatus.Pending,
    },
  };
}

const notifySubscribersOfEpisodePublicNote: (data: {
  episodePublicNote: IncidentEpisodePublicNote;
  trigger: SubscriberNotificationTrigger;
  host: Hostname;
  httpProtocol: Protocol;
  /*
   * Why the notification is not to be sent at all, decided from the row as
   * the run read it. It is settled as Skipped only once this run has claimed
   * it, so a decision made from an old read never overwrites a notification
   * queued again, or claimed by another run, since.
   */
  skipReason?: string | null | undefined;
}) => Promise<void> = async (data: {
  episodePublicNote: IncidentEpisodePublicNote;
  trigger: SubscriberNotificationTrigger;
  host: Hostname;
  httpProtocol: Protocol;
  skipReason?: string | null | undefined;
}): Promise<void> => {
  const { episodePublicNote, trigger, host, httpProtocol } = data;
  const copy: EpisodeNoteNotificationCopy = NOTIFICATION_COPY[trigger];
  // Whether this run owns the notification, and so may settle it.
  let claimed: boolean = false;

  /*
   * One of the project's slots for this job: a project already sending its
   * share of these notifications leaves this one Pending, so one tenant's
   * slow sends cannot hold every run (SubscriberNotificationRunLimit).
   */
  const projectSlot: SubscriberNotificationProjectSlot | null =
    await SubscriberNotificationRunLimit.takeProjectSlot({
      jobName: copy.jobName,
      projectId: episodePublicNote.projectId,
    });

  if (!projectSlot) {
    return;
  }

  try {
    logger.debug(`Processing episode public note ${episodePublicNote.id}.`, {
      projectId: episodePublicNote.projectId?.toString(),
      incidentEpisodeId: episodePublicNote.incidentEpisodeId?.toString(),
    });
    if (!episodePublicNote.incidentEpisodeId) {
      logger.debug(
        `Episode public note ${episodePublicNote.id} has no incidentEpisodeId; skipping.`,
        {
          projectId: episodePublicNote.projectId?.toString(),
        },
      );
      return; // skip if incidentEpisodeId is not set
    }

    /*
     * Pending to InProgress, only if no other run has claimed it and it has
     * not changed since this run read it (SubscriberNotificationClaim).
     *
     * Claimed before anything is decided about it: the run read the note when
     * it started, which can be minutes ago once earlier sends have taken
     * their time, so a decision to skip it could otherwise overwrite a
     * notification queued again, or claimed by another run, since. Only the
     * run that owns it settles it, Skipped included.
     */
    claimed = await SubscriberNotificationClaim.claim({
      service: IncidentEpisodePublicNoteService,
      id: episodePublicNote.id!,
      statusColumn: copy.statusColumn,
      version: episodePublicNote.version,
      alsoSet: getUpdateNotificationCoveredByPost({
        note: episodePublicNote,
        trigger: trigger,
      }),
    });

    if (!claimed) {
      logger.debug(
        `Episode public note ${episodePublicNote.id} was claimed by another run, or changed since this run read it; leaving it.`,
        {
          projectId: episodePublicNote.projectId?.toString(),
          incidentEpisodeId: episodePublicNote.incidentEpisodeId?.toString(),
        },
      );
      return;
    }

    if (data.skipReason) {
      logger.debug(
        `Skipping ${trigger === SubscriberNotificationTrigger.Updated ? "update " : ""}notification for episode public note ${episodePublicNote.id}: ${data.skipReason}`,
        {
          projectId: episodePublicNote.projectId?.toString(),
          incidentEpisodeId: episodePublicNote.incidentEpisodeId?.toString(),
        },
      );
      await setNotificationStatus({
        noteId: episodePublicNote.id!,
        trigger: trigger,
        status: StatusPageSubscriberNotificationStatus.Skipped,
        message: data.skipReason,
      });
      return;
    }

    // get the episode
    const episode: IncidentEpisode | null =
      await IncidentEpisodeService.findOneById({
        id: episodePublicNote.incidentEpisodeId!,
        props: {
          isRoot: true,
        },
        select: {
          _id: true,
          title: true,
          description: true,
          projectId: true,
          incidentSeverity: {
            name: true,
            color: true,
          },
          // Whether a status page shows it (StatusPageVisibility): visible, and not private.
          isVisibleOnStatusPage: true,
          isPrivate: true,
          episodeNumber: true,
          episodeNumberWithPrefix: true,
        },
      });

    if (!episode) {
      logger.debug(
        `Episode ${episodePublicNote.incidentEpisodeId} not found; marking public note ${episodePublicNote.id} as Skipped.`,
        {
          projectId: episodePublicNote.projectId?.toString(),
          incidentEpisodeId: episodePublicNote.incidentEpisodeId?.toString(),
        },
      );
      await setNotificationStatus({
        noteId: episodePublicNote.id!,
        trigger: trigger,
        status: StatusPageSubscriberNotificationStatus.Skipped,
        message:
          "Related episode not found. Skipping notifications to subscribers.",
      });
      return;
    }

    /*
     * The episode's incidents, with their monitors. The episode reaches the
     * union of the status pages its incidents reach, each through its own
     * status page scope.
     */
    const memberIncidents: Array<Incident> =
      await IncidentStatusPageScope.getEpisodeMemberIncidents(episode.id!);

    // Collect all unique monitors from member incidents
    const monitorIds: Set<string> = new Set();
    for (const memberIncident of memberIncidents) {
      for (const monitor of memberIncident.monitors || []) {
        if (monitor._id) {
          monitorIds.add(monitor._id.toString());
        }
      }
    }

    if (monitorIds.size === 0) {
      logger.debug(
        `Episode ${episode.id} has no monitors; marking public note ${episodePublicNote.id} as Skipped.`,
        {
          projectId: episode.projectId?.toString(),
          incidentEpisodeId: episode.id?.toString(),
        },
      );
      await setNotificationStatus({
        noteId: episodePublicNote.id!,
        trigger: trigger,
        status: StatusPageSubscriberNotificationStatus.Skipped,
        message:
          "No monitors are attached to the incidents in this episode. Skipping notifications.",
      });
      return;
    }

    const sendWindow: SubscriberNotificationSendWindow =
      SubscriberNotificationTiming.startSendWindow();
    const logAttributes: LogAttributes = {
      projectId: episode.projectId?.toString(),
      incidentEpisodeId: episode.id?.toString(),
    };
    logger.debug(
      `Episode public note ${episodePublicNote.id} status set to InProgress for subscriber notifications.`,
      {
        projectId: episode.projectId?.toString(),
        incidentEpisodeId: episode.id?.toString(),
      },
    );

    if (!StatusPageVisibility.isShown(episode)) {
      // Set status to Skipped for non-visible episodes
      logger.debug(
        `Episode ${episode.id} is not visible on status page; marking public note ${episodePublicNote.id} as Skipped.`,
        {
          projectId: episode.projectId?.toString(),
          incidentEpisodeId: episode.id?.toString(),
        },
      );
      await setNotificationStatus({
        noteId: episodePublicNote.id!,
        trigger: trigger,
        status: StatusPageSubscriberNotificationStatus.Skipped,
        message:
          "Notifications skipped as episode is not visible on status page.",
      });
      return;
    }

    /*
     * The status pages the episode's incidents reach - through their
     * monitors, each narrowed to the pages it is limited to - in name order.
     */
    const resolvedStatusPages: ResolvedIncidentStatusPages =
      await IncidentStatusPageScope.resolvePagesForIncidents({
        incidents: memberIncidents,
      });

    const statusPageToResources: Dictionary<Array<StatusPageResource>> =
      resolvedStatusPages.statusPageToResources;
    const statusPages: Array<StatusPage> = resolvedStatusPages.statusPages;

    logger.debug(
      `Episode ${episode.id} reaches ${statusPages.length} status page(s) for public note notifications; ${resolvedStatusPages.excludedStatusPages.length} left out by its incidents' status page scope.`,
      {
        projectId: episode.projectId?.toString(),
        incidentEpisodeId: episode.id?.toString(),
      },
    );

    const deliveryRecord: SubscriberNotificationDeliveryRecord =
      new SubscriberNotificationDeliveryRecord({
        dedupeEmailAndSms: resolvedStatusPages.isScoped,
      });

    deliveryRecord.addExcludedStatusPages(
      resolvedStatusPages.excludedStatusPages,
    );

    /*
     * Pre-compute markdown conversions for the note once per public note.
     * These values do not vary per status page or per subscriber, so
     * memoizing here avoids N redundant markdown parses during fan-out.
     */
    const noteHtml: string = await Markdown.convertToHTML(
      episodePublicNote.note || "",
      MarkdownContentType.Email,
    );
    const notePlainText: string = Markdown.convertToPlainText(
      episodePublicNote.note || "",
    );

    for (const statuspage of statusPages) {
      try {
        if (!statuspage.id) {
          logger.debug("Encountered a status page without an id; skipping.", {
            projectId: episode.projectId?.toString(),
            incidentEpisodeId: episode.id?.toString(),
          });
          continue;
        }

        /*
         * The page sends its subscribers nothing (Send Notifications to
         * Subscribers off): passed over with why, and not recorded as told.
         */
        if (!isSendingSubscriberNotifications(statuspage)) {
          logger.debug(
            `Status page ${statuspage.id} does not send notifications to its subscribers; skipping.`,
          );
          deliveryRecord.skipStatusPage(
            statuspage,
            StatusPageDeliverySkipReason.NotificationsOff,
          );
          continue;
        }

        if (!statuspage.showEpisodesOnStatusPage) {
          logger.debug(
            `Status page ${statuspage.id} hides episodes; skipping.`,
            {
              projectId: episode.projectId?.toString(),
              incidentEpisodeId: episode.id?.toString(),
            },
          );
          deliveryRecord.skipStatusPage(
            statuspage,
            StatusPageDeliverySkipReason.HidesEpisodes,
          );
          continue; // Do not send notification to subscribers if episodes are not visible on status page.
        }

        if (!sendWindow.isOpen()) {
          // Out of time before this page (SubscriberNotificationTiming).
          deliveryRecord.skipStatusPage(
            statuspage,
            StatusPageDeliverySkipReason.OutOfTime,
          );
          continue;
        }

        deliveryRecord.startStatusPage(statuspage);

        const statusPageURL: string = await StatusPageService.getStatusPageURL(
          statuspage.id,
        );
        const statusPageName: string =
          statuspage.pageTitle || statuspage.name || "Status Page";

        /*
         * The status page has no /episodes page: it shows an episode on its
         * incident detail route (/incidents/:id), which looks the id up as an
         * incident first and then as an episode. Linking anywhere else lands
         * subscribers on "page not found".
         */
        const episodeDetailsUrl: string =
          episode.id && statusPageURL
            ? URL.fromString(statusPageURL)
                .addRoute(`/incidents/${episode.id.toString()}`)
                .toString()
            : statusPageURL;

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

        const resourcesAffectedString: string =
          StatusPageResourceUtil.getResourcesGroupedByGroupName(
            statusPageToResources[statuspage._id!] || [],
          );
        const resourcesAffectedPlainText: string =
          StatusPageResourceUtil.getResourcesGroupedByGroupNameAsPlainText(
            statusPageToResources[statuspage._id!] || [],
          );

        /*
         * Every variable SubscriberNotificationTemplateVariables advertises for
         * the episode note events, built once per status page. The base object
         * holds the values that read the same on every channel; each channel
         * object below adds the format-dependent ones (note and
         * resourcesAffected), and every channel adds the subscriber's
         * unsubscribeUrl, so no channel can miss a variable the others have.
         *
         * Custom templates get each value in the format their channel renders:
         * HTML for the email body (it is wrapped only by BlankTemplate), plain
         * text for SMS and the email subject, and Markdown for Slack and Teams.
         * The note conversions are the memoized ones computed once per public
         * note above.
         *
         * The base values are plain text on every channel: the email body
         * escapes them (compileEmailBodyTemplate), and only the values wrapped
         * in SafeHtml go into it as HTML. The HTML resource list (escaped
         * names, "<br/>" between groups) is for email bodies alone; every text
         * channel gets the plain-text one.
         */
        const templateVariables: Record<string, string> =
          SubscriberTemplateValues.inPageLanguage(statuspage, {
            statusPageName: statusPageName,
            statusPageUrl: statusPageURL,
            detailsUrl: episodeDetailsUrl,
            // A default severity name in the page's language.
            episodeSeverity: SubscriberTemplateValues.stateName(
              StateListType.IncidentSeverity,
              episode.incidentSeverity?.name,
              " - ",
            ),
            episodeTitle: episode.title || "",
          });

        const emailBodyTemplateVariables: SubscriberNotificationEmailBodyTemplateVariables =
          {
            ...templateVariables,
            resourcesAffected: SafeHtml.fromTrustedHtml(
              resourcesAffectedString,
            ),
            note: SafeHtml.fromTrustedHtml(noteHtml),
          };

        const plainTextTemplateVariables: Record<string, string> = {
          ...templateVariables,
          resourcesAffected: resourcesAffectedPlainText,
          note: notePlainText,
        };

        /*
         * A custom Slack or Teams message is Markdown: every plain value - the
         * title, the names, the resource list - is escaped, so it reads as
         * typed and cannot become a link, an image, raw HTML or a chat mention
         * wherever the template places it (SubscriberMarkdownTemplateValues).
         * The addresses are OneUptime's own; the note stays Markdown.
         */
        const markdownTemplateVariables: Record<string, string> = {
          ...SubscriberMarkdownTemplateValues.fromPlainValues({
            ...templateVariables,
            resourcesAffected: resourcesAffectedPlainText,
          }),
          note: episodePublicNote.note || "",
        };

        // Send email to Email subscribers.

        /*
         * Every subscriber of the page, read in batches past LIMIT_MAX, a
         * bounded number at a time, each message awaited and counted sent or
         * failed (SubscriberNotificationFanOut).
         */
        await SubscriberNotificationFanOut.forEachSubscriber({
          statusPage: statuspage,
          record: deliveryRecord,
          sendWindow: sendWindow,
          logAttributes: logAttributes,
          handler: async (subscriber: StatusPageSubscriber): Promise<void> => {
            if (!subscriber._id) {
              logger.debug(
                "Encountered a subscriber without an _id; skipping.",
                {
                  projectId: episode.projectId?.toString(),
                  incidentEpisodeId: episode.id?.toString(),
                },
              );
              return;
            }

            const shouldNotifySubscriber: boolean =
              StatusPageSubscriberService.shouldSendNotification({
                subscriber: subscriber,
                statusPageResources:
                  statusPageToResources[statuspage._id!] || [],
                statusPage: statuspage,
                eventType: StatusPageEventType.Incident, // Episodes use incident event type
              });

            if (!shouldNotifySubscriber) {
              logger.debug(
                `Skipping subscriber ${subscriber._id} based on preferences for public note ${episodePublicNote.id}.`,
                {
                  projectId: episode.projectId?.toString(),
                  incidentEpisodeId: episode.id?.toString(),
                },
              );
              return;
            }

            deliveryRecord.recordSubscriberMatched();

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

            logger.debug(
              `Prepared unsubscribe link for subscriber ${subscriber._id} for public note ${episodePublicNote.id}.`,
              {
                projectId: episode.projectId?.toString(),
                incidentEpisodeId: episode.id?.toString(),
              },
            );

            // Add unsubscribeUrl to template variables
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

            /*
             * An email address or phone number already sent this in this send,
             * through an earlier page, is not sent it again (only when an
             * incident of the episode is scoped; see
             * SubscriberNotificationDeliveryRecord).
             */
            if (
              subscriber.subscriberPhone &&
              deliveryRecord.shouldSendSms({
                statusPage: statuspage,
                phone: subscriber.subscriberPhone,
              })
            ) {
              const phoneStr: string = subscriber.subscriberPhone.toString();
              const phoneMasked: string = `${phoneStr.slice(0, 2)}******${phoneStr.slice(-2)}`;
              logger.debug(
                `Sending SMS notification to subscriber ${subscriber._id} at ${phoneMasked} for public note ${episodePublicNote.id}.`,
                {
                  projectId: episode.projectId?.toString(),
                  incidentEpisodeId: episode.id?.toString(),
                },
              );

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
                          SubscriberSmsText.incidentUpdate,
                          {
                            title: episode.title || "-",
                            statusPageName: statusPageName,
                          },
                        ),
                        SubscriberMessageText.text(
                          translator,
                          copy.smsNoteSentence,
                        ),
                      ],
                      detailsUrl: episodeDetailsUrl,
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
              await deliveryRecord.deliver({
                statusPage: statuspage,
                method: StatusPageSubscriberNotificationMethod.SMS,
                // Which number it was, so a failed send frees it for a later page.
                to: sms.to,
                logAttributes: logAttributes,
                send: () => {
                  return SmsService.sendSms(sms, {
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
                    // An SMS the project cannot send (SMS off, no balance) is failed.
                    failIfNotSent: true,
                  });
                },
              });
            }

            if (
              subscriber.subscriberEmail &&
              deliveryRecord.shouldSendEmail({
                statusPage: statuspage,
                email: subscriber.subscriberEmail,
              })
            ) {
              const subscriberEmail: Email = subscriber.subscriberEmail;
              // send email here.
              logger.debug(
                `Sending email notification to subscriber ${subscriber._id} at ${subscriber.subscriberEmail} for public note ${episodePublicNote.id}.`,
                {
                  projectId: episode.projectId?.toString(),
                  incidentEpisodeId: episode.id?.toString(),
                },
              );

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
                        return translator.translateTemplate(
                          copy.customTemplateEmailSubject,
                          { title: episode.title || "" },
                        );
                      },
                    );

                await deliveryRecord.deliver({
                  statusPage: statuspage,
                  method: StatusPageSubscriberNotificationMethod.Email,
                  // Which address it was, so a failed send frees it for a later page.
                  to: subscriberEmail,
                  subject: compiledSubject,
                  logAttributes: logAttributes,
                  send: () => {
                    return MailService.sendMail(
                      {
                        toEmail: subscriberEmail,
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
                      },
                    );
                  },
                });
              } else {
                // The subject and the severity, in the subscriber's language.
                const subject: string = writeInLanguage(
                  language,
                  (translator: Translator): string => {
                    return translator.translateTemplate(copy.emailSubject, {
                      title: episode.title || "",
                    });
                  },
                );
                const episodeSeverity: string = episode.incidentSeverity?.name
                  ? writeInLanguage(
                      language,
                      (translator: Translator): string => {
                        return SubscriberMessageText.nameInLanguage(
                          translator,
                          StateListType.IncidentSeverity,
                          episode.incidentSeverity!.name,
                        );
                      },
                    )
                  : " - ";

                await deliveryRecord.deliver({
                  statusPage: statuspage,
                  method: StatusPageSubscriberNotificationMethod.Email,
                  // Which address it was, so a failed send frees it for a later page.
                  to: subscriberEmail,
                  subject: subject,
                  logAttributes: logAttributes,
                  send: () => {
                    return MailService.sendMail(
                      {
                        toEmail: subscriberEmail,
                        templateType: copy.emailTemplateType,
                        vars: {
                          note: noteHtml,
                          statusPageName: statusPageName,
                          statusPageUrl: statusPageURL,
                          detailsUrl: episodeDetailsUrl,
                          logoUrl: StatusPageEmailLogo.getLogoUrl({
                            statusPage: statuspage,
                            host: host,
                            httpProtocol: httpProtocol,
                          }),
                          isPublicStatusPage: statuspage.isPublicStatusPage
                            ? "true"
                            : "false",
                          resourcesAffected: resourcesAffectedString,
                          episodeSeverity: episodeSeverity,
                          ...EmailColorUtil.getTemplateVariables(
                            "episodeSeverity",
                            episode.incidentSeverity?.color,
                          ),
                          episodeTitle: episode.title || "",
                          unsubscribeUrl: unsubscribeUrl,
                          subscriberEmailNotificationFooterText:
                            StatusPageServiceType.getSubscriberEmailFooterText(
                              statuspage,
                            ),
                        },
                        subject: subject,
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
                      },
                    );
                  },
                });
              }
              logger.debug(
                `Email notification sent to subscriber ${subscriber._id} for public note ${episodePublicNote.id}.`,
                {
                  projectId: episode.projectId?.toString(),
                  incidentEpisodeId: episode.id?.toString(),
                },
              );
            }

            if (subscriber.slackIncomingWebhookUrl) {
              const slackIncomingWebhookUrl: URL =
                subscriber.slackIncomingWebhookUrl;
              // send slack message here.
              logger.debug(
                `Sending Slack notification to subscriber ${subscriber._id} via incoming webhook for public note ${episodePublicNote.id}.`,
                {
                  projectId: episode.projectId?.toString(),
                  incidentEpisodeId: episode.id?.toString(),
                },
              );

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
                markdownMessage = writeInLanguage(
                  language,
                  (translator: Translator): string => {
                    return SubscriberMessageText.incidentNoteChatMessage(
                      translator,
                      {
                        title: episode.title,
                        sentence: copy.chatNoteSentence,
                        resourcesAffected: resourcesAffectedPlainText,
                        severityName: episode.incidentSeverity?.name,
                        note: episodePublicNote.note,
                        statusPageUrl: statusPageURL,
                        unsubscribeUrl: unsubscribeUrl,
                      },
                    );
                  },
                );
              }

              await deliveryRecord.deliver({
                statusPage: statuspage,
                method: StatusPageSubscriberNotificationMethod.Slack,
                logAttributes: logAttributes,
                send: () => {
                  return SlackUtil.sendMessageToChannelViaIncomingWebhook({
                    url: slackIncomingWebhookUrl,
                    text: SlackUtil.convertMarkdownToSlackRichText(
                      markdownMessage,
                    ),
                  });
                },
              });
              logger.debug(
                `Slack notification sent to subscriber ${subscriber._id} for public note ${episodePublicNote.id}.`,
                {
                  projectId: episode.projectId?.toString(),
                  incidentEpisodeId: episode.id?.toString(),
                },
              );
            }

            if (subscriber.microsoftTeamsIncomingWebhookUrl) {
              const microsoftTeamsIncomingWebhookUrl: URL =
                subscriber.microsoftTeamsIncomingWebhookUrl;
              // send Teams message here.
              logger.debug(
                `Sending Microsoft Teams notification to subscriber ${subscriber._id} via incoming webhook for public note ${episodePublicNote.id}.`,
                {
                  projectId: episode.projectId?.toString(),
                  incidentEpisodeId: episode.id?.toString(),
                },
              );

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
                markdownMessage = writeInLanguage(
                  language,
                  (translator: Translator): string => {
                    return SubscriberMessageText.incidentNoteChatMessage(
                      translator,
                      {
                        title: episode.title,
                        sentence: copy.chatNoteSentence,
                        resourcesAffected: resourcesAffectedPlainText,
                        severityName: episode.incidentSeverity?.name,
                        note: episodePublicNote.note,
                        statusPageUrl: statusPageURL,
                        unsubscribeUrl: unsubscribeUrl,
                      },
                    );
                  },
                );
              }

              await deliveryRecord.deliver({
                statusPage: statuspage,
                method: StatusPageSubscriberNotificationMethod.MicrosoftTeams,
                logAttributes: logAttributes,
                send: () => {
                  return MicrosoftTeamsUtil.sendMessageToChannelViaIncomingWebhook(
                    {
                      url: microsoftTeamsIncomingWebhookUrl,
                      text: markdownMessage,
                    },
                  );
                },
              });
              logger.debug(
                `Microsoft Teams notification sent to subscriber ${subscriber._id} for public note ${episodePublicNote.id}.`,
                {
                  projectId: episode.projectId?.toString(),
                  incidentEpisodeId: episode.id?.toString(),
                },
              );
            }

            if (subscriber.subscriberWebhook) {
              const subscriberWebhook: URL = subscriber.subscriberWebhook;

              await deliveryRecord.deliver({
                statusPage: statuspage,
                method: StatusPageSubscriberNotificationMethod.Webhook,
                logAttributes: logAttributes,
                send: () => {
                  return StatusPageSubscriberWebhookUtil.sendWebhookNotification(
                    {
                      webhookUrl: subscriberWebhook,
                      isAddedByTeam: subscriber.isAddedByTeam,
                      payload: {
                        eventType: copy.webhookEventType,
                        statusPageId: statuspage.id!.toString(),
                        statusPageName: statusPageName,
                        statusPageUrl: statusPageURL,
                        unsubscribeUrl: unsubscribeUrl,
                        data: {
                          episodeId: episode.id?.toString() || "",
                          episodeTitle: episode.title || "",
                          incidentSeverity:
                            episode.incidentSeverity?.name || "",
                          resourcesAffected: resourcesAffectedPlainText,
                          note: episodePublicNote.note || "",
                          detailsUrl: episodeDetailsUrl,
                        },
                      },
                    },
                  );
                },
              });
            }
          },
        });
      } catch (err) {
        /*
         * One page failing - a subscriber read, its URL, a template lookup -
         * does not stop the send: the page is recorded as failed part-way,
         * and the send goes on to the next one and settles as usual, with
         * the per-page record and the feed item.
         */
        logger.error(err, logAttributes);
        deliveryRecord.skipStatusPage(
          statuspage,
          StatusPageDeliverySkipReason.Failed,
        );
      }
    }

    const deliveryMarkdown: string = deliveryRecord.toMarkdown();

    /*
     * Fell short when a message failed, or the send stopped before it
     * reached every subscriber: the notification settles as Failed.
     */
    const sendFellShort: boolean = deliveryRecord.hasFailures();

    if (sendFellShort) {
      logger.debug(
        `Not every subscriber was sent the public note notification for episode: ${episode.id}`,
        logAttributes,
      );

      await IncidentEpisodeFeedService.createIncidentEpisodeFeedItem({
        incidentEpisodeId: episode.id!,
        projectId: episode.projectId!,
        incidentEpisodeFeedEventType:
          IncidentEpisodeFeedEventType.SubscriberNotificationSent,
        displayColor: Red500,
        feedInfoInMarkdown:
          mdText`📧 **Not every subscriber was sent the notification** that ${copy.feedSentReason} this [Episode ${episode.episodeNumberWithPrefix || "#" + episode.episodeNumber}](${(await IncidentEpisodeService.getEpisodeLinkInDashboard(episode.projectId!, episode.id!)).toString()}).`.toString(),
        // The note, then each status page with what was sent and what failed.
        moreInformationInMarkdown: [
          mdText`**Public Note:**

${FeedMarkdown.asMarkdown(episodePublicNote.note)}`.toString(),
          deliveryMarkdown,
        ]
          .filter(Boolean)
          .join("\n\n"),
      });
    } else if (deliveryRecord.hasMatchedAnySubscriber()) {
      logger.debug(
        `Notification sent to subscribers for public note added to episode: ${episode.id}`,
        logAttributes,
      );

      await IncidentEpisodeFeedService.createIncidentEpisodeFeedItem({
        incidentEpisodeId: episode.id!,
        projectId: episode.projectId!,
        incidentEpisodeFeedEventType:
          IncidentEpisodeFeedEventType.SubscriberNotificationSent,
        displayColor: Blue500,
        feedInfoInMarkdown:
          mdText`📧 **Notification sent to subscribers** because ${copy.feedSentReason} this [Episode ${episode.episodeNumberWithPrefix || "#" + episode.episodeNumber}](${(await IncidentEpisodeService.getEpisodeLinkInDashboard(episode.projectId!, episode.id!)).toString()}).`.toString(),
        // The note, then each status page, its subject and what was sent.
        moreInformationInMarkdown: [
          mdText`**Public Note:**

${FeedMarkdown.asMarkdown(episodePublicNote.note)}`.toString(),
          deliveryMarkdown,
        ]
          .filter(Boolean)
          .join("\n\n"),
      });

      logger.debug("Episode Feed created", logAttributes);
    } else {
      logger.debug(
        `No subscribers were notified for public note added to episode: ${episode.id}. All status pages either hide episodes or had no matching subscribers.`,
        logAttributes,
      );

      await IncidentEpisodeFeedService.createIncidentEpisodeFeedItem({
        incidentEpisodeId: episode.id!,
        projectId: episode.projectId!,
        incidentEpisodeFeedEventType:
          IncidentEpisodeFeedEventType.SubscriberNotificationSent,
        displayColor: Yellow500,
        feedInfoInMarkdown:
          mdText`📧 **No notification sent to subscribers** for ${copy.feedNotSentSubject} on [Episode ${episode.episodeNumberWithPrefix || "#" + episode.episodeNumber}](${(await IncidentEpisodeService.getEpisodeLinkInDashboard(episode.projectId!, episode.id!)).toString()}).`.toString(),
        moreInformationInMarkdown: [
          "Subscriber notifications were skipped because every associated status page either does not send notifications to its subscribers, hides episodes, is left out by the status page scope of the episode's incidents, or had no matching subscribers.",
          deliveryMarkdown,
        ]
          .filter(Boolean)
          .join("\n\n"),
      });
    }

    // Settle: Success, or Failed with what was sent and failed per page.
    await setNotificationStatus({
      noteId: episodePublicNote.id!,
      trigger: trigger,
      status: sendFellShort
        ? StatusPageSubscriberNotificationStatus.Failed
        : StatusPageSubscriberNotificationStatus.Success,
      message: deliveryRecord.toStatusMessage({
        sentMessage: copy.successMessage,
        retryScope: SubscriberNotificationRetryScope.EveryPage,
      }),
    });
    logger.debug(
      `Episode public note ${episodePublicNote.id} marked as ${sendFellShort ? "Failed" : "Success"} for subscriber notifications.`,
      logAttributes,
    );
  } catch (err) {
    logger.error(
      `Error sending notification for episode public note ${episodePublicNote.id}: ${err}`,
      {
        projectId: episodePublicNote.projectId?.toString(),
        incidentEpisodeId: episodePublicNote.incidentEpisodeId?.toString(),
      },
    );

    /*
     * Only a notification this run claimed is its to fail. Anything before
     * the claim leaves it Pending for the next run.
     */
    if (!claimed) {
      return;
    }

    // Set status to Failed with error reason
    await setNotificationStatus({
      noteId: episodePublicNote.id!,
      trigger: trigger,
      status: StatusPageSubscriberNotificationStatus.Failed,
      message: (err as Error).message,
    });
  } finally {
    await projectSlot.release();
  }
};

RunCron(
  "IncidentEpisodePublicNote:SendNotificationToSubscribers",
  {
    schedule: EVERY_MINUTE,
    runOnStartup: false,
    // Sized to one notification's send window (SubscriberNotificationTiming).
    timeoutInMS: SubscriberNotificationTiming.JOB_TIMEOUT_IN_MS,
  },
  SubscriberNotificationRunLimit.limit(
    "IncidentEpisodePublicNote:SendNotificationToSubscribers",
    async () => {
      const runClock: SubscriberNotificationRunClock =
        SubscriberNotificationTiming.startRun();

      // First, mark public notes as Skipped if they should not be notified
      const notesToSkip: Array<IncidentEpisodePublicNote> =
        await IncidentEpisodePublicNoteService.findBy({
          query: {
            subscriberNotificationStatusOnNoteCreated:
              StatusPageSubscriberNotificationStatus.Pending,
            shouldStatusPageSubscribersBeNotifiedOnNoteCreated: false,
          },
          props: {
            isRoot: true,
          },
          limit: LIMIT_MAX,
          skip: 0,
          select: {
            _id: true,
          },
        });

      logger.debug(
        `Found ${notesToSkip.length} episode public note(s) to mark as Skipped (subscribers should not be notified).`,
      );

      for (const note of notesToSkip) {
        logger.debug(
          `Marking episode public note ${note.id} as Skipped for subscriber notifications.`,
        );
        await IncidentEpisodePublicNoteService.updateOneById({
          id: note.id!,
          data: {
            subscriberNotificationStatusOnNoteCreated:
              StatusPageSubscriberNotificationStatus.Skipped,
            subscriberNotificationStatusMessage:
              "Notifications skipped as subscribers are not to be notified for this note.",
          },
          props: {
            isRoot: true,
            ignoreHooks: true,
          },
        });
        logger.debug(
          `Episode public note ${note.id} marked as Skipped for subscriber notifications.`,
        );
      }

      // get all episode public notes that need notification

      const host: Hostname = await DatabaseConfig.getHost();
      const httpProtocol: Protocol = await DatabaseConfig.getHttpProtocol();

      const episodePublicNotes: Array<IncidentEpisodePublicNote> =
        await IncidentEpisodePublicNoteService.findBy({
          query: {
            subscriberNotificationStatusOnNoteCreated:
              StatusPageSubscriberNotificationStatus.Pending,
            shouldStatusPageSubscribersBeNotifiedOnNoteCreated: true,
            // Published notes only: one waiting for approval is told to nobody yet.
            isPublished: true,
          },
          props: {
            isRoot: true,
          },
          limit: LIMIT_MAX,
          skip: 0,
          /*
           * Oldest first, and each sent in full before the next: a state
           * change or note queued before another reaches subscribers before it
           * (the default order is newest first).
           */
          sort: {
            createdAt: SortOrder.Ascending,
          },
          select: {
            _id: true,
            // What the claim checks the row against (SubscriberNotificationClaim).
            version: true,
            note: true,
            incidentEpisodeId: true,
            projectId: true,
            // An update notification this one covers (getUpdateNotificationCoveredByPost).
            subscriberNotificationStatusOnNoteUpdated: true,
          },
        });

      logger.debug(
        `Found ${episodePublicNotes.length} episode public note(s) to notify subscribers for.`,
      );

      for (const episodePublicNote of episodePublicNotes) {
        if (!runClock.canClaimAnotherNotification()) {
          /*
           * Whatever this run claims now might not finish before its timeout.
           * The rest stay Pending for the runs that follow.
           */
          logger.debug(
            "Leaving the remaining episode public notes for the next run.",
          );
          break;
        }

        await notifySubscribersOfEpisodePublicNote({
          episodePublicNote: episodePublicNote,
          trigger: SubscriberNotificationTrigger.Created,
          host: host,
          httpProtocol: httpProtocol,
        });
      }
    },
  ),
);

/*
 * Sends the notification an editor asked for when they updated a public note
 * (see SubscriberUpdateNotification). IncidentEpisodePublicNoteService sets
 * the status column to Pending when an edit carries that request, and the
 * dashboard's retry button does the same after a failure.
 */
RunCron(
  "IncidentEpisodePublicNote:SendUpdateNotificationToSubscribers",
  {
    schedule: EVERY_MINUTE,
    runOnStartup: false,
    // Sized to one notification's send window (SubscriberNotificationTiming).
    timeoutInMS: SubscriberNotificationTiming.JOB_TIMEOUT_IN_MS,
  },
  SubscriberNotificationRunLimit.limit(
    "IncidentEpisodePublicNote:SendUpdateNotificationToSubscribers",
    async () => {
      const runClock: SubscriberNotificationRunClock =
        SubscriberNotificationTiming.startRun();

      const updatedNotes: Array<IncidentEpisodePublicNote> =
        await IncidentEpisodePublicNoteService.findBy({
          query: {
            subscriberNotificationStatusOnNoteUpdated:
              StatusPageSubscriberNotificationStatus.Pending,
            // Published notes only: one waiting for approval is told to nobody yet.
            isPublished: true,
          },
          props: {
            isRoot: true,
          },
          limit: LIMIT_MAX,
          skip: 0,
          /*
           * Oldest first, and each sent in full before the next: a state
           * change or note queued before another reaches subscribers before it
           * (the default order is newest first).
           */
          sort: {
            createdAt: SortOrder.Ascending,
          },
          select: {
            _id: true,
            // What the claim checks the row against (SubscriberNotificationClaim).
            version: true,
            note: true,
            incidentEpisodeId: true,
            projectId: true,
            subscriberNotificationStatusOnNoteCreated: true,
          },
        });

      logger.debug(
        `Found ${updatedNotes.length} updated episode public note(s) to notify subscribers about.`,
      );

      if (updatedNotes.length === 0) {
        return;
      }

      const host: Hostname = await DatabaseConfig.getHost();
      const httpProtocol: Protocol = await DatabaseConfig.getHttpProtocol();

      for (const episodePublicNote of updatedNotes) {
        if (!runClock.canClaimAnotherNotification()) {
          // As above: the rest stay Pending for the runs that follow.
          logger.debug(
            "Leaving the remaining updated episode public notes for the next run.",
          );
          break;
        }

        try {
          /*
           * The note's 'posted' notification is being sent right now, with the
           * note as it was read before this edit. Left Pending, untouched: a
           * later run sends the update once that has settled
           * (SubscriberUpdateNotification).
           */
          if (
            SubscriberUpdateNotification.isOriginalNotificationBeingSent(
              episodePublicNote.subscriberNotificationStatusOnNoteCreated,
            )
          ) {
            logger.debug(
              `Episode public note ${episodePublicNote.id}'s posted notification is being sent; its update notification waits for it.`,
              {
                projectId: episodePublicNote.projectId?.toString(),
                incidentEpisodeId:
                  episodePublicNote.incidentEpisodeId?.toString(),
              },
            );
            continue;
          }

          await notifySubscribersOfEpisodePublicNote({
            episodePublicNote: episodePublicNote,
            trigger: SubscriberNotificationTrigger.Updated,
            host: host,
            httpProtocol: httpProtocol,
            // Settled as Skipped once claimed (see the function).
            skipReason:
              SubscriberUpdateNotification.getSkipReasonForOriginalNotificationStatus(
                episodePublicNote.subscriberNotificationStatusOnNoteCreated,
              ),
          });
        } catch (err) {
          logger.error(err);
        }
      }
    },
  ),
);
