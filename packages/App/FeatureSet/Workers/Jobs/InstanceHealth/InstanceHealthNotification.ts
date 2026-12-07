import InstanceHealthLog, {
  InstanceHealthLogEventType,
  InstanceHealthLogStatus,
} from "Common/Models/DatabaseModels/InstanceHealthLog";
import User from "Common/Models/DatabaseModels/User";
import {
  AdminDashboardClientURL,
  HomeClientUrl,
  Host,
} from "Common/Server/EnvironmentConfig";
import InstanceHealthLogService from "Common/Server/Services/InstanceHealthLogService";
import MailService from "Common/Server/Services/MailService";
import UserService from "Common/Server/Services/UserService";
import { TOLD_ELSEWHERE_KEY } from "Common/Server/Utils/InstanceHealth/InstanceHealthToldElsewhere";
import logger from "Common/Server/Utils/Logger";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import OneUptimeDate from "Common/Types/Date";
import LIMIT_MAX from "Common/Types/Database/LimitMax";
import Dictionary from "Common/Types/Dictionary";
import EmailTemplateType from "Common/Types/Email/EmailTemplateType";
import {
  INSTANCE_HEALTH_NOTIFICATION_WORDS,
  InstanceHealthLogValue,
  InstanceHealthLogWords,
  getInstanceHealthLogColumns,
} from "Common/Types/InstallationHealth/InstanceHealthLogWords";
import { JSONObject, JSONValue } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import { getUserWritingLanguage } from "Common/Types/UserLanguage";
import {
  getIncidentStartedAt,
  getIncidentStartedAtToKeep,
  INCIDENT_STARTED_AT_KEY,
  tellMasterAdminsItIsOver,
} from "./InstanceHealthResolvedEmail";

/*
 * How long a failed or half-delivered notification waits before delivery is
 * retried. Long enough that a broken SMTP configuration cannot mail-bomb every
 * master admin, short enough that a transient outage self-heals.
 */
export const RETRY_COOLDOWN_IN_MINUTES: number = 60;

export interface NotificationDeliverySummary {
  attempted: number;
  succeeded: number;
  failed: number;
}

/*
 * What a notification's email says, in one reader's language (#12803): its
 * subject, badge, detail rows, what to do, and its button.
 */
export interface InstanceHealthEmailWords {
  subject: string;
  badgeText: string;
  details: Array<{ title: string; text: string }>;
  remediation: string;
  healthPageButtonText?: string | undefined;
}

/*
 * The outcome of one instance-health check. `isBreaching` is the only field the
 * state machine branches on; everything else shapes the log row and the email.
 *
 * There are three outcomes, and only two of them are this object:
 *   breaching        -> this object, isBreaching true
 *   clear            -> this object, isBreaching false (resolves an open notification)
 *   cannot evaluate  -> null
 *
 * "Cannot evaluate" means the datastore could not be probed right now. It is
 * strictly transient: it holds the current state so an unreachable datastore
 * cannot resolve a live notification and then immediately re-raise it. A check
 * that has become permanently inapplicable is NOT this case — see notApplicable
 * below, which resolves instead. Getting that wrong strands the stream.
 */
export interface InstanceHealthCheckResult {
  isBreaching: boolean;
  isCritical: boolean;
  // Subject line and body headline for the notification email.
  subject: string;
  badgeText: string;
  // Ordered detail rows rendered in the email's detail box.
  details: Array<{ title: string; text: string }>;
  // What the operator should do about it.
  remediation: string;
  breachMessage: string;
  resolvedMessage: string;
  /*
   * The subject of the email that says it is over (#12788), where the
   * notification sends one (sendsResolvedEmail); `subject` when left out.
   */
  resolvedSubject?: string | undefined;
  observedPercent?: number | undefined;
  thresholdPercent?: number | undefined;
  metadata?: JSONObject | undefined;
  /*
   * In each reader's language (#12803), where the check can write it so:
   * the email, for each master admin in the language on their account
   * (subject, badgeText, details, remediation are the English); the email
   * that says it is over, likewise; and what the check found, as its
   * health-log rows keep it (InstanceHealthLogWords) beside breachMessage
   * and resolvedMessage. Left out, all of it is in English.
   */
  emailIn?: ((language: string) => InstanceHealthEmailWords) | undefined;
  resolvedEmailIn?:
    | ((language: string) => { subject: string; message: string })
    | undefined;
  breachWords?: InstanceHealthLogWords | undefined;
  resolvedWords?: InstanceHealthLogWords | undefined;
}

/*
 * How a notification went, about what the check found (#12803): nothing when
 * the check keeps no words of what it found.
 */
export function getWordsAboutBreach(
  check: InstanceHealthCheckResult,
  template: string,
  values?: Record<string, InstanceHealthLogValue> | undefined,
): InstanceHealthLogWords | undefined {
  if (!check.breachWords) {
    return undefined;
  }

  return {
    template: template,
    values: { ...(values || {}), breach: check.breachWords },
  };
}

export function getErrorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

/*
 * A check whose precondition has gone away — a limit the admin cleared, a
 * resource that no longer exists. It is NOT the same as an unevaluatable check:
 * this one is known to be inapplicable, so it must clear any open notification
 * rather than hold it. Holding it would strand NotificationActive forever,
 * because nothing else can ever move that stream again, and the strand would
 * silently suppress every future breach of the same event type.
 *
 * The email-shaped fields are never read: a non-breaching result only ever
 * produces a Resolved row.
 */
export function notApplicable(data: {
  subject: string;
  resolvedMessage: string;
  snapshot?: unknown;
}): InstanceHealthCheckResult {
  return {
    isBreaching: false,
    isCritical: false,
    subject: data.subject,
    badgeText: "Not Applicable",
    details: [],
    remediation: "",
    breachMessage: data.resolvedMessage,
    resolvedMessage: data.resolvedMessage,
    metadata:
      data.snapshot === undefined
        ? { resolutionDetail: "CheckNoLongerApplicable" }
        : {
            resolutionDetail: "CheckNoLongerApplicable",
            snapshot: serializeForMetadata(data.snapshot),
          },
  };
}

export function serializeForMetadata(value: unknown): JSONValue {
  return JSON.parse(
    JSON.stringify(value, (_key: string, currentValue: unknown): unknown => {
      return typeof currentValue === "bigint"
        ? currentValue.toString()
        : currentValue;
    }),
  ) as JSONValue;
}

export function mergeMetadata(
  current: JSONObject | undefined,
  additions: JSONObject,
): JSONObject {
  return Object.assign({}, current || {}, additions);
}

export function bytesToReadable(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) {
    return "0 B";
  }

  const units: Array<string> = ["B", "KB", "MB", "GB", "TB", "PB"];
  const exponent: number = Math.min(
    Math.floor(Math.log(bytes) / Math.log(1024)),
    units.length - 1,
  );
  const scaled: number = bytes / Math.pow(1024, exponent);
  const decimals: number = scaled >= 10 || exponent === 0 ? 0 : 1;

  return `${scaled.toFixed(decimals)} ${units[exponent]}`;
}

/*
 * addRoute mutates the URL it is called on, so this must build from a copy.
 * Appending to the AdminDashboardClientURL singleton would compound the route
 * on every send.
 */
export function getAdminDashboardHealthLink(healthRoute: string): string {
  if (!Host) {
    return "";
  }

  return URL.fromString(AdminDashboardClientURL.toString())
    .addRoute(new Route(healthRoute))
    .toString();
}

export async function createInstanceHealthLog(data: {
  eventType: InstanceHealthLogEventType;
  status: InstanceHealthLogStatus;
  message: string;
  // The message as words the reader's language writes (#12803).
  words?: InstanceHealthLogWords | undefined;
  completedAt?: Date | undefined;
  nextCheckAt?: Date | undefined;
  capacityBeforePercent?: number | undefined;
  capacityAfterPercent?: number | undefined;
  thresholdPercent?: number | undefined;
  metadata?: JSONObject | undefined;
}): Promise<InstanceHealthLog> {
  const log: InstanceHealthLog = new InstanceHealthLog();
  log.eventType = data.eventType;
  log.status = data.status;
  log.message = data.message;

  if (data.words) {
    const columns: { messageTemplate: string; messageValues: JSONObject } =
      getInstanceHealthLogColumns(data.words);
    log.messageTemplate = columns.messageTemplate;
    log.messageValues = columns.messageValues;
  }

  if (data.completedAt !== undefined) {
    log.completedAt = data.completedAt;
  }
  if (data.nextCheckAt !== undefined) {
    log.nextCheckAt = data.nextCheckAt;
  }
  if (data.capacityBeforePercent !== undefined) {
    log.capacityBeforePercent = data.capacityBeforePercent;
  }
  if (data.capacityAfterPercent !== undefined) {
    log.capacityAfterPercent = data.capacityAfterPercent;
  }
  if (data.thresholdPercent !== undefined) {
    log.thresholdPercent = data.thresholdPercent;
  }
  if (data.metadata !== undefined) {
    log.metadata = data.metadata;
  }

  return await InstanceHealthLogService.create({
    data: log,
    props: {
      isRoot: true,
    },
  });
}

// A row's words, beside the message it is updated with (#12803).
function setWords(
  row: InstanceHealthLog,
  words: InstanceHealthLogWords | undefined,
): void {
  if (!words) {
    return;
  }

  const columns: { messageTemplate: string; messageValues: JSONObject } =
    getInstanceHealthLogColumns(words);
  row.messageTemplate = columns.messageTemplate;
  row.messageValues = columns.messageValues;
}

async function updateInstanceHealthLog(data: {
  id: ObjectID;
  data: Partial<InstanceHealthLog>;
  props: { isRoot: boolean };
}): Promise<void> {
  await InstanceHealthLogService.updateOneById(data as never);
}

/*
 * Detail rows are rendered by a Handlebars template that cannot iterate an
 * arbitrary-length array, so the fixed detail1..detail6 slots below carry them.
 * Anything past the sixth row is dropped from the email but survives in the log
 * row's metadata.
 */
const MAX_EMAIL_DETAIL_ROWS: number = 6;

export async function sendInstanceHealthNotificationToMasterAdmins(data: {
  templateType: EmailTemplateType;
  check: InstanceHealthCheckResult;
  healthPageLink: string;
  healthPageButtonText: string;
}): Promise<NotificationDeliverySummary> {
  const summary: NotificationDeliverySummary = {
    attempted: 0,
    succeeded: 0,
    failed: 0,
  };

  /*
   * The email's words and variables for a reader of `language`, once per
   * language: English unless the check writes them in other languages
   * (emailIn, #12803).
   */
  const emails: Map<string, { subject: string; vars: Dictionary<string> }> =
    new Map<string, { subject: string; vars: Dictionary<string> }>();

  const getEmail: (language: string) => {
    subject: string;
    vars: Dictionary<string>;
  } = (language: string): { subject: string; vars: Dictionary<string> } => {
    const kept: { subject: string; vars: Dictionary<string> } | undefined =
      emails.get(language);

    if (kept) {
      return kept;
    }

    const words: InstanceHealthEmailWords = data.check.emailIn
      ? data.check.emailIn(language)
      : {
          subject: data.check.subject,
          badgeText: data.check.badgeText,
          details: data.check.details,
          remediation: data.check.remediation,
        };
    const vars: Dictionary<string> = {
      subject: words.subject,
      badgeType: data.check.isCritical ? "critical" : "warning",
      badgeText: words.badgeText,
      oneuptimeHost: Host,
      homeURL: Host ? HomeClientUrl.toString() : "",
      healthPageLink: data.healthPageLink,
      healthPageButtonText:
        words.healthPageButtonText || data.healthPageButtonText,
      remediation: words.remediation,
    };

    words.details
      .slice(0, MAX_EMAIL_DETAIL_ROWS)
      .forEach(
        (detail: { title: string; text: string }, index: number): void => {
          vars[`detail${index + 1}Title`] = detail.title;
          vars[`detail${index + 1}Text`] = detail.text;
        },
      );

    const email: { subject: string; vars: Dictionary<string> } = {
      subject: words.subject,
      vars: vars,
    };

    emails.set(language, email);

    return email;
  };

  let skip: number = 0;

  for (;;) {
    const users: Array<User> = await UserService.findBy({
      query: {
        isMasterAdmin: true,
        isDisabled: false,
        isBlocked: false,
      },
      select: {
        _id: true,
        email: true,
        language: true,
      },
      skip,
      limit: LIMIT_MAX,
      props: {
        isRoot: true,
      },
    });

    for (const user of users) {
      if (!user.email) {
        continue;
      }

      summary.attempted++;

      // In the language on their account, where the check writes in it.
      const language: string | undefined = data.check.emailIn
        ? getUserWritingLanguage(user)
        : undefined;
      const email: { subject: string; vars: Dictionary<string> } = getEmail(
        language || "en",
      );

      try {
        const response: Awaited<ReturnType<typeof MailService.sendMail>> =
          await MailService.sendMail(
            {
              toEmail: user.email,
              templateType: data.templateType,
              subject: email.subject,
              isSubjectLiteral: true,
              vars: email.vars,
              ...(language ? { language: language } : {}),
            },
            {
              userId: user.id || undefined,
            },
          );

        if (response.isSuccess()) {
          summary.succeeded++;
        } else {
          summary.failed++;
        }
      } catch (error) {
        summary.failed++;
        logger.error(
          `InstanceHealth: Failed to email an instance-health warning: ${getErrorMessage(error)}`,
        );
      }
    }

    if (users.length < LIMIT_MAX) {
      break;
    }

    skip += users.length;
  }

  return summary;
}

/*
 * The shared threshold-crossing state machine behind every instance-health
 * notification. It keeps one durable InstanceHealthLog stream per event type
 * and moves it through:
 *
 *   (none) --breach--> Running --delivered--> NotificationActive --recovery--> Resolved
 *                         \--no delivery--> Failed --cooldown--> (retry)
 *
 * NotificationActive is the suppression state: while it holds, a still-breaching
 * check sends nothing, so an operator gets one email per incident rather than
 * one per tick. Recovery is what clears it, which is why an unevaluatable check
 * must pass check: null and not a synthesized "not breaching".
 *
 * With escalatesWhenCritical, a check told while it was only near its limit
 * is told once more when it turns critical (#12783), through the same
 * Running -> NotificationActive rows. Each row it opens records whether it
 * told critical (notifiedAsCritical); a row from before it records nothing,
 * and is taken as told, so an upgrade never emails anyone twice.
 */
export async function evaluateInstanceHealthNotification(data: {
  eventType: InstanceHealthLogEventType;
  templateType: EmailTemplateType;
  healthRoute: string;
  healthPageButtonText: string;
  isEnabled: boolean;
  latestLog: InstanceHealthLog | null;
  check: InstanceHealthCheckResult | null;
  /*
   * Email the master admins once it clears, with how long it lasted
   * (#12788, InstanceHealthResolvedEmail): the capacity checks do.
   */
  sendsResolvedEmail?: boolean | undefined;
  /*
   * Whether another notification already told the master admins of the
   * same condition (#12788, InstanceHealthToldElsewhere): a breach is then
   * noted as told, and not emailed again.
   */
  isToldElsewhere?: (() => Promise<boolean>) | undefined;
  escalatesWhenCritical?: boolean | undefined;
}): Promise<void> {
  const isActive: boolean =
    data.latestLog?.status === InstanceHealthLogStatus.NotificationActive;
  const isRetryableFailure: boolean =
    data.latestLog?.status === InstanceHealthLogStatus.Failed;
  const isPendingDelivery: boolean =
    data.latestLog?.status === InstanceHealthLogStatus.Running;

  if (!data.isEnabled) {
    /*
     * Turning a check off must also end any cycle it left open, or re-enabling
     * it months later would inherit a stale NotificationActive and stay silent
     * through a real breach.
     */
    if (isActive || isRetryableFailure || isPendingDelivery) {
      await createInstanceHealthLog({
        eventType: data.eventType,
        status: InstanceHealthLogStatus.Resolved,
        message:
          "This instance-health notification state was resolved because the notification was disabled.",
        words: { template: INSTANCE_HEALTH_NOTIFICATION_WORDS.disabled },
        completedAt: OneUptimeDate.getCurrentDate(),
        metadata: {
          resolutionReason: "NotificationsDisabled",
        },
      });
    }

    return;
  }

  // The datastore could not be probed. Hold the current state rather than guess.
  if (!data.check) {
    return;
  }

  if (
    (isRetryableFailure || isPendingDelivery) &&
    data.latestLog?.nextCheckAt &&
    data.latestLog.nextCheckAt.getTime() >
      OneUptimeDate.getCurrentDate().getTime() &&
    data.check.isBreaching
  ) {
    return;
  }

  /*
   * One condition, one email (#12788): told by the notification that tells
   * the same thing, it is noted as told here, and cleared as any other.
   */
  if (
    data.check.isBreaching &&
    !isActive &&
    data.isToldElsewhere &&
    (await data.isToldElsewhere())
  ) {
    await createInstanceHealthLog({
      eventType: data.eventType,
      status: InstanceHealthLogStatus.NotificationActive,
      message: `${data.check.breachMessage} Not emailed: another notification already told the master admins of it.`,
      words: getWordsAboutBreach(
        data.check,
        INSTANCE_HEALTH_NOTIFICATION_WORDS.toldElsewhere,
      ),
      capacityBeforePercent: data.check.observedPercent,
      thresholdPercent: data.check.thresholdPercent,
      metadata: mergeMetadata(data.check.metadata, {
        [TOLD_ELSEWHERE_KEY]: true,
        /*
         * Whether it was critical when told (#12783): turning critical
         * later, it is told once more from here, as any other.
         */
        ...(data.escalatesWhenCritical
          ? { notifiedAsCritical: data.check.isCritical }
          : {}),
      }),
    });

    return;
  }

  // Told near its limit, critical now: told once more.
  const isEscalation: boolean =
    Boolean(data.escalatesWhenCritical) &&
    isActive &&
    data.check.isBreaching &&
    data.check.isCritical &&
    data.latestLog?.metadata?.["notifiedAsCritical"] === false;

  if (data.check.isBreaching && (!isActive || isEscalation)) {
    /*
     * Persist pending delivery before sending mail. If this worker dies while
     * delivering, the durable cooldown prevents an immediate duplicate burst;
     * after it expires, delivery is safe to retry instead of staying silently
     * suppressed forever.
     */
    const activeLog: InstanceHealthLog = await createInstanceHealthLog({
      eventType: data.eventType,
      status: InstanceHealthLogStatus.Running,
      message: isEscalation
        ? `${data.check.breachMessage} It is critical now, so the master admins are told again. Notification delivery is pending.`
        : `${data.check.breachMessage} Notification delivery is pending.`,
      words: getWordsAboutBreach(
        data.check,
        isEscalation
          ? INSTANCE_HEALTH_NOTIFICATION_WORDS.pendingCritical
          : INSTANCE_HEALTH_NOTIFICATION_WORDS.pending,
      ),
      nextCheckAt: OneUptimeDate.getSomeMinutesAfter(RETRY_COOLDOWN_IN_MINUTES),
      capacityBeforePercent: data.check.observedPercent,
      thresholdPercent: data.check.thresholdPercent,
      metadata:
        data.escalatesWhenCritical || data.sendsResolvedEmail
          ? mergeMetadata(data.check.metadata, {
              ...(data.escalatesWhenCritical
                ? { notifiedAsCritical: data.check.isCritical }
                : {}),
              // When it began, kept across retries, for how long it lasted (#12788).
              ...(data.sendsResolvedEmail
                ? {
                    [INCIDENT_STARTED_AT_KEY]: getIncidentStartedAtToKeep(
                      data.latestLog,
                      OneUptimeDate.getCurrentDate(),
                    ).toISOString(),
                  }
                : {}),
            })
          : data.check.metadata,
    });

    /*
     * Declared outside the try so the catch can tell "the send never happened"
     * from "the send succeeded and only the bookkeeping afterwards failed".
     * Those need opposite outcomes, and conflating them re-mails every master
     * admin an hour later over a database hiccup.
     */
    let delivery: NotificationDeliverySummary | null = null;

    try {
      delivery = await sendInstanceHealthNotificationToMasterAdmins({
        templateType: data.templateType,
        check: data.check,
        healthPageLink: getAdminDashboardHealthLink(data.healthRoute),
        healthPageButtonText: data.healthPageButtonText,
      });

      if (activeLog.id) {
        const noSuccessfulDelivery: boolean = delivery.succeeded === 0;
        const updateData: InstanceHealthLog = new InstanceHealthLog();
        updateData.status = noSuccessfulDelivery
          ? InstanceHealthLogStatus.Failed
          : InstanceHealthLogStatus.NotificationActive;
        updateData.completedAt = noSuccessfulDelivery
          ? OneUptimeDate.getCurrentDate()
          : (null as unknown as Date);
        updateData.nextCheckAt = noSuccessfulDelivery
          ? OneUptimeDate.getSomeMinutesAfter(RETRY_COOLDOWN_IN_MINUTES)
          : (null as unknown as Date);
        updateData.metadata = mergeMetadata(activeLog.metadata, {
          notificationDelivery: serializeForMetadata(delivery),
        });
        updateData.message = noSuccessfulDelivery
          ? `${data.check.breachMessage} No notification email was delivered; retrying after a cooldown.`
          : `${data.check.breachMessage} Notification email delivery: ` +
            `${delivery.succeeded} succeeded, ${delivery.failed} failed.`;
        setWords(
          updateData,
          getWordsAboutBreach(
            data.check,
            noSuccessfulDelivery
              ? INSTANCE_HEALTH_NOTIFICATION_WORDS.noneDelivered
              : INSTANCE_HEALTH_NOTIFICATION_WORDS.delivered,
            noSuccessfulDelivery
              ? {}
              : { succeeded: delivery.succeeded, failed: delivery.failed },
          ),
        );

        await updateInstanceHealthLog({
          id: activeLog.id,
          data: updateData,
          props: {
            isRoot: true,
          },
        });
      }
    } catch (error) {
      /*
       * A send that already succeeded stays succeeded. Only the record of it is
       * missing, so the notification is marked active and no retry is scheduled
       * — recording this as a delivery failure would mail every master admin a
       * second time once the cooldown expired.
       */
      const wasDelivered: boolean = (delivery?.succeeded ?? 0) > 0;

      if (activeLog.id) {
        const updateData: InstanceHealthLog = new InstanceHealthLog();
        updateData.status = wasDelivered
          ? InstanceHealthLogStatus.NotificationActive
          : InstanceHealthLogStatus.Failed;
        updateData.message = wasDelivered
          ? `${data.check.breachMessage} Notification email delivery: ` +
            `${delivery?.succeeded} succeeded, ${delivery?.failed} failed. ` +
            `Recording the result then failed: ${getErrorMessage(error)}`
          : `${data.check.breachMessage} Notification delivery failed before any confirmed email: ` +
            getErrorMessage(error);
        setWords(
          updateData,
          getWordsAboutBreach(
            data.check,
            wasDelivered
              ? INSTANCE_HEALTH_NOTIFICATION_WORDS.deliveredThenNotRecorded
              : INSTANCE_HEALTH_NOTIFICATION_WORDS.notDelivered,
            wasDelivered
              ? {
                  succeeded: delivery?.succeeded ?? 0,
                  failed: delivery?.failed ?? 0,
                  error: getErrorMessage(error),
                }
              : { error: getErrorMessage(error) },
          ),
        );
        updateData.completedAt = wasDelivered
          ? (null as unknown as Date)
          : OneUptimeDate.getCurrentDate();
        updateData.nextCheckAt = wasDelivered
          ? (null as unknown as Date)
          : OneUptimeDate.getSomeMinutesAfter(RETRY_COOLDOWN_IN_MINUTES);
        updateData.metadata = mergeMetadata(activeLog.metadata, {
          notificationDeliveryError: getErrorMessage(error),
          ...(delivery
            ? { notificationDelivery: serializeForMetadata(delivery) }
            : {}),
        });

        await updateInstanceHealthLog({
          id: activeLog.id,
          data: updateData,
          props: {
            isRoot: true,
          },
        });
      }

      throw error;
    }

    return;
  }

  if (
    !data.check.isBreaching &&
    (isActive || isRetryableFailure || isPendingDelivery)
  ) {
    const resolvedLog: InstanceHealthLog = await createInstanceHealthLog({
      eventType: data.eventType,
      status: InstanceHealthLogStatus.Resolved,
      message: data.check.resolvedMessage,
      words: data.check.resolvedWords,
      completedAt: OneUptimeDate.getCurrentDate(),
      capacityAfterPercent: data.check.observedPercent,
      thresholdPercent: data.check.thresholdPercent,
      metadata: mergeMetadata(data.check.metadata, {
        resolutionReason: "ConditionCleared",
      }),
    });

    /*
     * Said to be over by email too (#12788), once the email that said it
     * began went out from here: never for a breach nobody was emailed of.
     */
    if (
      data.sendsResolvedEmail &&
      isActive &&
      data.latestLog?.metadata?.[TOLD_ELSEWHERE_KEY] !== true
    ) {
      await tellMasterAdminsItIsOver({
        subject: data.check.resolvedSubject || data.check.subject,
        message: data.check.resolvedMessage,
        // In each master admin's language, where the check writes in it (#12803).
        messageIn: data.check.resolvedEmailIn,
        startedAt: getIncidentStartedAt(data.latestLog),
        now: OneUptimeDate.getCurrentDate(),
        healthPageLink: getAdminDashboardHealthLink(data.healthRoute),
        resolvedLog: resolvedLog,
      });
    }
  }
}
