import InstanceHealthLog, {
  InstanceHealthLogStatus,
} from "Common/Models/DatabaseModels/InstanceHealthLog";
import MailService from "Common/Server/Services/MailService";
import InstanceHealthLogService from "Common/Server/Services/InstanceHealthLogService";
import logger from "Common/Server/Utils/Logger";
import { RESOLVED_EMAIL_DELIVERED_KEY } from "Common/Server/Utils/ServerAlerts/CapacityEmailCoverage";
import { getServerTranslator } from "Common/Server/Utils/ServerTranslation";
import MasterAdminRecipients, {
  MasterAdminRecipient,
} from "Common/Server/Utils/ServerAlerts/MasterAdminRecipients";
import PartialEntity from "Common/Types/Database/PartialEntity";
import EmailTemplateType from "Common/Types/Email/EmailTemplateType";
import InstanceCapacityUtil from "Common/Types/InstanceCapacity/InstanceCapacity";
import { JSONObject } from "Common/Types/JSON";
import SafeHtml from "Common/Types/SafeHtml";
import { forHowLong } from "Common/Types/ServerSending/ServerChannelAlerts";
import { Translator, translationKey } from "Common/Types/Translator";

// How long it lasted, in the reader's language (#12803).
export const RESOLVED_EMAIL_LASTED: string = translationKey(
  "It lasted {{duration}}.",
);

/*
 * SAYING IT IS OVER, BY EMAIL (#12788).
 *
 * An instance-health notification emails every master admin when a check
 * breaches, and wrote only a Resolved row once it cleared: from the inbox
 * nobody could tell whether it was over. A notification that sends one
 * (sendsResolvedEmail: the capacity checks) now emails them once it
 * clears, with how long it lasted - from when the incident began, kept on
 * its rows as INCIDENT_STARTED_AT_KEY across retries - and the page to
 * look at. Only once the email that said it began went out: a breach
 * nobody heard of is not said to be over.
 *
 * Best effort: an email that cannot be sent is logged, and changes nothing
 * else. The Resolved row records whether any master admin took it
 * (RESOLVED_EMAIL_DELIVERED_KEY), so Outage Notifications do not say it
 * again to the same addresses (CapacityEmailCoverage).
 */

// When the incident a notification's rows belong to began.
export const INCIDENT_STARTED_AT_KEY: string = "incidentStartedAt";

export interface ResolvedEmailDelivery {
  attempted: number;
  succeeded: number;
  failed: number;
}

/*
 * When the incident a stream's latest row belongs to began: as kept on
 * it, else when the row was made (a row from before it was kept).
 */
export function getIncidentStartedAt(
  log: InstanceHealthLog | null | undefined,
): Date | null {
  const kept: unknown = log?.metadata?.[INCIDENT_STARTED_AT_KEY];

  if (typeof kept === "string" && !Number.isNaN(Date.parse(kept))) {
    return new Date(kept);
  }

  if (!log?.createdAt) {
    return null;
  }

  const createdAt: Date = new Date(log.createdAt);

  return Number.isNaN(createdAt.getTime()) ? null : createdAt;
}

/*
 * When the incident a stream's new pending row belongs to began: the one
 * it is in still - its email failed, or never finished, and is tried again,
 * or it was told near its limit and is told once more now it is critical
 * (#12783, escalatesWhenCritical) - or now, for one that begins.
 */
export function getIncidentStartedAtToKeep(
  latestLog: InstanceHealthLog | null | undefined,
  now: Date,
): Date {
  const isOngoing: boolean =
    latestLog?.status === InstanceHealthLogStatus.Failed ||
    latestLog?.status === InstanceHealthLogStatus.Running ||
    latestLog?.status === InstanceHealthLogStatus.NotificationActive;

  return (isOngoing ? getIncidentStartedAt(latestLog) : null) || now;
}

/*
 * The email's body, as the simple message template takes it (HTML): what
 * is healthy again and how long it lasted, as text, then the page.
 */
export function getResolvedEmailHtml(data: {
  message: string;
  lastedMs: number | null;
  healthPageLink: string;
  // Its words' language, where the message is in it (#12803); English without.
  translator?: Translator | undefined;
}): string {
  const lasted: string =
    data.lastedMs === null || data.lastedMs < 0
      ? ""
      : data.translator
        ? ` ${data.translator.translateTemplate(RESOLVED_EMAIL_LASTED, {
            duration: InstanceCapacityUtil.formatDuration(
              data.lastedMs,
              data.translator,
            ),
          })}`
        : ` It lasted ${forHowLong(data.lastedMs)}.`;
  const text: string = SafeHtml.escape(`${data.message}${lasted}`);

  if (!data.healthPageLink) {
    return text;
  }

  const link: string = SafeHtml.escape(data.healthPageLink);

  return `${text} <br/> <br/> <a href="${link}">${link}</a>`;
}

// One email to each master admin with an address, through the server's own email.
export async function sendResolvedEmailToMasterAdmins(data: {
  subject: string;
  html: string;
  /*
   * The email in a master admin's language (#12803), where it can be
   * written so: each is sent it in the language on their account.
   */
  emailIn?:
    | ((language: string) => { subject: string; html: string })
    | undefined;
}): Promise<ResolvedEmailDelivery> {
  const delivery: ResolvedEmailDelivery = {
    attempted: 0,
    succeeded: 0,
    failed: 0,
  };

  const masterAdmins: Array<MasterAdminRecipient> =
    await MasterAdminRecipients.readMasterAdmins();

  for (const admin of masterAdmins) {
    if (!admin.email) {
      continue;
    }

    delivery.attempted++;

    try {
      const language: string | undefined = data.emailIn
        ? admin.language || "en"
        : undefined;
      const email: { subject: string; html: string } =
        data.emailIn && language
          ? data.emailIn(language)
          : { subject: data.subject, html: data.html };
      const response: Awaited<ReturnType<typeof MailService.sendMail>> =
        await MailService.sendMail(
          {
            toEmail: admin.email,
            templateType: EmailTemplateType.SimpleMessage,
            subject: email.subject,
            isSubjectLiteral: true,
            vars: { subject: email.subject, message: email.html },
            ...(language ? { language: language } : {}),
          },
          { userId: admin.id },
        );

      if (response.isSuccess()) {
        delivery.succeeded++;
      } else {
        delivery.failed++;
      }
    } catch (error) {
      delivery.failed++;
      logger.error(
        `InstanceHealth: could not email a master admin that a notification is over: ${error instanceof Error ? error.message : String(error)}`,
      );
    }
  }

  return delivery;
}

/*
 * Emails the master admins that it is over, and records on the Resolved
 * row whether any of them took it. Never throws.
 */
export async function tellMasterAdminsItIsOver(data: {
  subject: string;
  message: string;
  // The subject and message in a reader's language, where the check has them (#12803).
  messageIn?:
    | ((language: string) => { subject: string; message: string })
    | undefined;
  startedAt: Date | null;
  now: Date;
  healthPageLink: string;
  resolvedLog: InstanceHealthLog;
}): Promise<void> {
  try {
    const lastedMs: number | null = data.startedAt
      ? data.now.getTime() - data.startedAt.getTime()
      : null;
    const messageIn:
      | ((language: string) => { subject: string; message: string })
      | undefined = data.messageIn;
    const delivery: ResolvedEmailDelivery =
      await sendResolvedEmailToMasterAdmins({
        subject: data.subject,
        html: getResolvedEmailHtml({
          message: data.message,
          lastedMs: lastedMs,
          healthPageLink: data.healthPageLink,
        }),
        emailIn: messageIn
          ? (language: string): { subject: string; html: string } => {
              const words: { subject: string; message: string } =
                messageIn(language);

              return {
                subject: words.subject,
                html: getResolvedEmailHtml({
                  message: words.message,
                  lastedMs: lastedMs,
                  healthPageLink: data.healthPageLink,
                  translator: getServerTranslator(language, {
                    readByAPerson: true,
                  }),
                }),
              };
            }
          : undefined,
      });

    if (!data.resolvedLog.id) {
      return;
    }

    /*
     * Set by name, as the server sets its other JSON columns: a JSON value
     * spelled out in a PartialEntity is a type too deep to check.
     */
    const update: PartialEntity<InstanceHealthLog> = {};
    const metadata: JSONObject = Object.assign(
      {},
      data.resolvedLog.metadata || {},
      {
        resolvedEmailDelivery: { ...delivery },
        [RESOLVED_EMAIL_DELIVERED_KEY]: delivery.succeeded > 0,
      },
    );

    (update as Record<string, unknown>)["metadata"] = metadata;

    await InstanceHealthLogService.updateOneById({
      id: data.resolvedLog.id,
      data: update,
      props: { isRoot: true },
    });
  } catch (error) {
    logger.error(
      `InstanceHealth: could not tell master admins that a notification is over: ${error instanceof Error ? error.message : String(error)}`,
    );
  }
}
