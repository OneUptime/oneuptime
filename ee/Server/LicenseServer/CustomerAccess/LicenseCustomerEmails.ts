import EnterpriseLicense from "Common/Models/DatabaseModels/EnterpriseLicense";
import EnterpriseLicenseInstance from "Common/Models/DatabaseModels/EnterpriseLicenseInstance";
import EnterpriseLicenseInstanceService from "Common/Server/Services/EnterpriseLicenseInstanceService";
import MailService from "Common/Server/Services/MailService";
import logger from "Common/Server/Utils/Logger";
import RequestOriginUtil from "Common/Server/Utils/RequestOrigin/RequestOriginUtil";
import EmptyResponseData from "Common/Types/API/EmptyResponse";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import LIMIT_MAX from "Common/Types/Database/LimitMax";
import OneUptimeDate from "Common/Types/Date";
import Dictionary from "Common/Types/Dictionary";
import Email from "Common/Types/Email";
import EmailTemplateType from "Common/Types/Email/EmailTemplateType";
import EnterpriseLicenseActivityType from "Common/Types/EnterpriseLicense/EnterpriseLicenseActivityType";
import EnterpriseLicenseEmailDelivery from "Common/Types/EnterpriseLicense/EnterpriseLicenseEmailDelivery";
import { ENTERPRISE_LICENSE_PAGE_LINK_VALID_FOR_DAYS } from "Common/Types/EnterpriseLicense/EnterpriseLicensePage";
import EnterpriseLicenseReminderStage from "Common/Types/EnterpriseLicense/EnterpriseLicenseReminderStage";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import RequestOrigin from "Common/Types/RequestOrigin";
import EnterpriseLicenseContacts from "Common/Utils/EnterpriseLicense/EnterpriseLicenseContacts";
import EnterpriseLicenseUsageUtil from "Common/Utils/EnterpriseLicense/EnterpriseLicenseUsage";
import {
  getLicenseExpiryReminderCopy,
  LicenseExpiryReminderCopy,
} from "../LicenseExpiryReminderCopy";
import { getReminderDedupKey } from "./ExpiryReminderSchedule";
import LicenseActivity from "./LicenseActivity";
import LicensePageLinks, { LicensePageLink } from "./LicensePageLinks";

/*
 * THE EMAILS AN ENTERPRISE LICENSE'S CUSTOMER GETS (#13779).
 *
 * Who is told:
 *
 *   - the license's contacts (EnterpriseLicenseContacts: its email and the
 *     others OneUptime keeps for it). Each gets an email of their own, with
 *     a link of their own to the license page (LicensePageLinks);
 *   - for a renewal, a reminder and the user limit email, the master admins
 *     of the license's installations too, as the installations report them
 *     every day. They run the installations, so they are told what to do on
 *     them - but get no link: the page is the contacts';
 *   - for a reminder and the user limit email, the address OneUptime keeps
 *     its own copy at (GlobalConfig's enterpriseLicenseNotificationEmail).
 *
 * Every email is claimed first (LicenseActivity): an automatic one with a
 * key that names it, so it goes out once; one a person sends again from
 * the Admin Dashboard with none. Then each person is sent theirs, and the
 * claim records how many the mail service took.
 *
 * The emails never hold the license key: the page shows it, to whoever
 * opens it with their link. They hold its masked form, as the license
 * screens show it.
 */

export enum LicenseEmailKind {
  Ready = "ready",
  Renewed = "renewed",
}

// Why a person is sent a license's email: the last line of each.
export enum LicenseRecipientRole {
  Contact = "contact",
  MasterAdmin = "master-admin",
  OneUptimeCopy = "oneuptime-copy",
}

export interface LicenseRecipient {
  email: string;
  role: LicenseRecipientRole;
}

// One person's email, ready to send.
interface PreparedLicenseEmail {
  subject: string;
  templateType: EmailTemplateType;
  vars: Dictionary<string | JSONObject>;
}

export interface LicenseEmailResult {
  // False when the email had been claimed before, and nothing was sent.
  claimed: boolean;
  delivery: EnterpriseLicenseEmailDelivery;
  recipients: Array<string>;
}

// What the emails read of a license.
export const LICENSE_EMAIL_SELECT: {
  _id: true;
  companyName: true;
  email: true;
  otherContactEmails: true;
  licenseKey: true;
  expiresAt: true;
  isEvaluationLicense: true;
  userLimit: true;
} = {
  _id: true,
  companyName: true,
  email: true,
  otherContactEmails: true,
  licenseKey: true,
  expiresAt: true,
  isEvaluationLicense: true,
  userLimit: true,
};

const RECIPIENT_REASONS: Record<LicenseRecipientRole, string> = {
  [LicenseRecipientRole.Contact]:
    "You are receiving this email because you are a contact for this OneUptime Enterprise license.",
  [LicenseRecipientRole.MasterAdmin]:
    "You are receiving this email because you are a master admin of a OneUptime installation that uses this license.",
  [LicenseRecipientRole.OneUptimeCopy]:
    "You are receiving a copy of this email because this address gets OneUptime's Enterprise license notifications.",
};

const LOG_PREFIX: string = "Enterprise license server:";

/*
 * How long after a user limit email the next one may go: a week, less
 * half a day, so the daily job's next email falls on the same weekday
 * however long each run takes.
 */
export const USER_LIMIT_EMAIL_INTERVAL_IN_MS: number =
  6.5 * 24 * 60 * 60 * 1000;

export default class LicenseCustomerEmails {
  // The license's contacts: they get the license page.
  public static getContacts(license: EnterpriseLicense): Array<string> {
    return EnterpriseLicenseContacts.getContacts(license);
  }

  // The master admins of the license's installations, as they last reported.
  public static async getMasterAdminEmails(
    licenseId: ObjectID,
  ): Promise<Array<string>> {
    const instances: Array<EnterpriseLicenseInstance> =
      await EnterpriseLicenseInstanceService.findBy({
        query: {
          enterpriseLicenseId: licenseId,
        },
        select: {
          _id: true,
          masterAdminEmails: true,
        },
        sort: {
          createdAt: SortOrder.Ascending,
        },
        skip: 0,
        limit: LIMIT_MAX,
        props: {
          isRoot: true,
        },
      });

    return LicenseCustomerEmails.getMasterAdminEmailsOf(instances);
  }

  public static getMasterAdminEmailsOf(
    instances: Array<EnterpriseLicenseInstance>,
  ): Array<string> {
    const emails: Array<string> = [];

    for (const instance of instances) {
      for (const email of instance.masterAdminEmails || []) {
        const address: string =
          typeof email === "string" ? email.trim().toLowerCase() : "";

        if (address && Email.isValid(address) && !emails.includes(address)) {
          emails.push(address);
        }
      }
    }

    return emails;
  }

  /*
   * Everyone an email goes to, each once, in the role that gives them the
   * most: a contact who is also a master admin is a contact.
   */
  public static getRecipients(data: {
    contacts: Array<string>;
    masterAdmins?: Array<string> | undefined;
    oneUptimeCopy?: string | undefined;
  }): Array<LicenseRecipient> {
    const recipients: Array<LicenseRecipient> = [];
    const seen: Set<string> = new Set<string>();

    const add: (email: string, role: LicenseRecipientRole) => void = (
      email: string,
      role: LicenseRecipientRole,
    ): void => {
      const address: string = email.trim().toLowerCase();

      if (!address || seen.has(address) || !Email.isValid(address)) {
        return;
      }

      seen.add(address);
      recipients.push({ email: address, role });
    };

    for (const email of data.contacts) {
      add(email, LicenseRecipientRole.Contact);
    }

    for (const email of data.masterAdmins || []) {
      add(email, LicenseRecipientRole.MasterAdmin);
    }

    if (data.oneUptimeCopy) {
      add(data.oneUptimeCopy, LicenseRecipientRole.OneUptimeCopy);
    }

    return recipients;
  }

  // What every license email says about the license.
  public static getLicenseVars(
    license: EnterpriseLicense,
  ): Dictionary<string> {
    return {
      companyName: license.companyName || "your company",
      licenseKey: EnterpriseLicenseUsageUtil.maskLicenseKey(
        license.licenseKey || "",
      ),
      expiresAt: license.expiresAt
        ? OneUptimeDate.getDateAsFormattedString(license.expiresAt, {
            onlyShowDate: true,
          })
        : "",
      licenseType: license.isEvaluationLicense ? "Evaluation" : "Production",
      userLimit:
        typeof license.userLimit === "number" && license.userLimit > 0
          ? `${license.userLimit} users`
          : "No limit",
      linkValidDays: ENTERPRISE_LICENSE_PAGE_LINK_VALID_FOR_DAYS.toString(),
    };
  }

  /*
   * The license email (a new license, or one sent again from the Admin
   * Dashboard) or its renewal. A key makes it an automatic email, sent
   * once.
   */
  public static async sendLicenseEmail(data: {
    license: EnterpriseLicense;
    kind: LicenseEmailKind;
    dedupKey?: string | undefined;
    now?: Date | undefined;
  }): Promise<LicenseEmailResult> {
    const license: EnterpriseLicense = data.license;
    const contacts: Array<string> = LicenseCustomerEmails.getContacts(license);
    const masterAdmins: Array<string> =
      data.kind === LicenseEmailKind.Renewed
        ? await LicenseCustomerEmails.getMasterAdminEmails(license.id!)
        : [];

    const recipients: Array<LicenseRecipient> =
      LicenseCustomerEmails.getRecipients({ contacts, masterAdmins });

    const companyName: string = license.companyName || "your company";
    const vars: Dictionary<string> = LicenseCustomerEmails.getLicenseVars(
      license,
    );

    const isReady: boolean = data.kind === LicenseEmailKind.Ready;

    return await LicenseCustomerEmails.sendClaimed({
      license,
      activityType: isReady
        ? EnterpriseLicenseActivityType.LicenseEmail
        : EnterpriseLicenseActivityType.RenewalEmail,
      dedupKey: data.dedupKey,
      recipients,
      now: data.now,
      build: async (
        recipient: LicenseRecipient,
      ): Promise<PreparedLicenseEmail> => {
        const pageVars: Dictionary<string> =
          await LicenseCustomerEmails.getPageVars({
            license,
            recipient,
            now: data.now,
          });

        return {
          subject: isReady
            ? `Your OneUptime Enterprise license for ${companyName} is ready`
            : `Your OneUptime Enterprise license for ${companyName} is renewed until ${vars["expiresAt"]}`,
          templateType: isReady
            ? EmailTemplateType.EnterpriseLicenseReady
            : EmailTemplateType.EnterpriseLicenseRenewed,
          vars: {
            ...vars,
            ...pageVars,
            recipientReason: RECIPIENT_REASONS[recipient.role],
          },
        };
      },
    });
  }

  // A link to the license page that one of its contacts asked for on the page.
  public static async sendPageLink(data: {
    license: EnterpriseLicense;
    email: string;
    origin?: RequestOrigin | undefined;
    now?: Date | undefined;
  }): Promise<LicenseEmailResult> {
    const license: EnterpriseLicense = data.license;
    const companyName: string = license.companyName || "your company";

    return await LicenseCustomerEmails.sendClaimed({
      license,
      activityType: EnterpriseLicenseActivityType.PageLinkEmail,
      recipients: [
        { email: data.email.toLowerCase(), role: LicenseRecipientRole.Contact },
      ],
      actorEmail: data.email,
      now: data.now,
      build: async (
        recipient: LicenseRecipient,
      ): Promise<PreparedLicenseEmail> => {
        return {
          subject: `Your OneUptime Enterprise license page for ${companyName}`,
          templateType: EmailTemplateType.EnterpriseLicensePageLink,
          vars: {
            ...LicenseCustomerEmails.getLicenseVars(license),
            ...(await LicenseCustomerEmails.getPageVars({
              license,
              recipient,
              now: data.now,
            })),
            ...RequestOriginUtil.getEmailVars({
              origin: data.origin,
              at: data.now,
            }),
          },
        };
      },
    });
  }

  // One expiry reminder, once for its stage and the license's expiry.
  public static async sendExpiryReminder(data: {
    license: EnterpriseLicense;
    stage: EnterpriseLicenseReminderStage;
    masterAdmins: Array<string>;
    oneUptimeCopy?: string | undefined;
    now: Date;
  }): Promise<LicenseEmailResult> {
    const license: EnterpriseLicense = data.license;
    const expiresAt: Date = license.expiresAt!;

    const copy: LicenseExpiryReminderCopy = getLicenseExpiryReminderCopy({
      companyName: license.companyName || "your company",
      expiresAt,
      now: data.now,
      isEvaluation: Boolean(license.isEvaluationLicense),
    });

    return await LicenseCustomerEmails.sendClaimed({
      license,
      activityType: EnterpriseLicenseActivityType.ExpiryReminder,
      reminderStage: data.stage,
      dedupKey: getReminderDedupKey({ stage: data.stage, expiresAt }),
      recipients: LicenseCustomerEmails.getRecipients({
        contacts: LicenseCustomerEmails.getContacts(license),
        masterAdmins: data.masterAdmins,
        oneUptimeCopy: data.oneUptimeCopy,
      }),
      now: data.now,
      build: async (
        recipient: LicenseRecipient,
      ): Promise<PreparedLicenseEmail> => {
        return {
          subject: copy.subject,
          templateType: EmailTemplateType.EnterpriseLicenseExpiryReminder,
          vars: {
            ...LicenseCustomerEmails.getLicenseVars(license),
            ...(await LicenseCustomerEmails.getPageVars({
              license,
              recipient,
              now: data.now,
            })),
            emailTitle: copy.emailTitle,
            expiryStatus: copy.expiryStatus,
            expiryStatusMessage: copy.expiryStatusMessage,
            recipientReason: RECIPIENT_REASONS[recipient.role],
          },
        };
      },
    });
  }

  /*
   * The license is over its user limit: at most once a week. The last one
   * sent decides; the key, a day's, keeps two workers from sending it twice.
   */
  public static async sendUserLimitEmail(data: {
    license: EnterpriseLicense;
    userCount: number;
    instanceCount: number;
    masterAdmins: Array<string>;
    oneUptimeCopy?: string | undefined;
    now: Date;
  }): Promise<LicenseEmailResult> {
    const license: EnterpriseLicense = data.license;
    const userLimit: number = license.userLimit || 0;
    const companyName: string = license.companyName || "your company";

    const lastSentAt: Date | null = await LicenseActivity.getLastAt({
      licenseId: license.id!,
      activityType: EnterpriseLicenseActivityType.UserLimitEmail,
    });

    if (
      lastSentAt &&
      data.now.getTime() - lastSentAt.getTime() <
        USER_LIMIT_EMAIL_INTERVAL_IN_MS
    ) {
      return {
        claimed: false,
        delivery: EnterpriseLicenseEmailDelivery.Sent,
        recipients: [],
      };
    }

    return await LicenseCustomerEmails.sendClaimed({
      license,
      activityType: EnterpriseLicenseActivityType.UserLimitEmail,
      dedupKey: LicenseCustomerEmails.getUserLimitDedupKey(data.now),
      recipients: LicenseCustomerEmails.getRecipients({
        contacts: LicenseCustomerEmails.getContacts(license),
        masterAdmins: data.masterAdmins,
        oneUptimeCopy: data.oneUptimeCopy,
      }),
      now: data.now,
      build: async (
        recipient: LicenseRecipient,
      ): Promise<PreparedLicenseEmail> => {
        return {
          subject: `[Action Required] OneUptime Enterprise license for ${companyName} is over its user limit`,
          templateType: EmailTemplateType.EnterpriseLicenseUserLimitBreach,
          vars: {
            ...LicenseCustomerEmails.getLicenseVars(license),
            ...(await LicenseCustomerEmails.getPageVars({
              license,
              recipient,
              now: data.now,
            })),
            userLimit: userLimit.toString(),
            currentUserCount: data.userCount.toString(),
            usersOverLimit: Math.max(0, data.userCount - userLimit).toString(),
            instanceCount: data.instanceCount.toString(),
            recipientReason: RECIPIENT_REASONS[recipient.role],
          },
        };
      },
    });
  }

  // One key per day since the epoch: the user limit email, once a day at most.
  public static getUserLimitDedupKey(now: Date): string {
    const day: number = Math.floor(now.getTime() / (24 * 60 * 60 * 1000));

    return `UserLimit:${day}`;
  }

  /*
   * The page's address for a recipient: a link of their own for a contact,
   * and where a link is asked for, for all.
   */
  private static async getPageVars(data: {
    license: EnterpriseLicense;
    recipient: LicenseRecipient;
    now?: Date | undefined;
  }): Promise<Dictionary<string>> {
    const vars: Dictionary<string> = {
      requestLinkUrl: await LicensePageLinks.getPageUrl(),
    };

    if (data.recipient.role === LicenseRecipientRole.Contact) {
      const link: LicensePageLink = await LicensePageLinks.create({
        licenseId: data.license.id!,
        email: data.recipient.email,
        now: data.now,
      });

      vars["licensePageUrl"] = link.url;
    }

    return vars;
  }

  private static async sendClaimed(data: {
    license: EnterpriseLicense;
    activityType: EnterpriseLicenseActivityType;
    reminderStage?: EnterpriseLicenseReminderStage | undefined;
    dedupKey?: string | undefined;
    recipients: Array<LicenseRecipient>;
    actorEmail?: string | undefined;
    now?: Date | undefined;
    build: (recipient: LicenseRecipient) => Promise<PreparedLicenseEmail>;
  }): Promise<LicenseEmailResult> {
    const addresses: Array<string> = data.recipients.map(
      (recipient: LicenseRecipient): string => {
        return recipient.email;
      },
    );

    const activityId: ObjectID | null = await LicenseActivity.claim({
      licenseId: data.license.id!,
      activityType: data.activityType,
      reminderStage: data.reminderStage,
      dedupKey: data.dedupKey,
      recipients: addresses,
      licenseExpiresAt: data.license.expiresAt,
      actorEmail: data.actorEmail,
      deliveryStatus:
        addresses.length === 0
          ? EnterpriseLicenseEmailDelivery.NoRecipients
          : EnterpriseLicenseEmailDelivery.Sending,
    });

    if (!activityId) {
      return {
        claimed: false,
        delivery: EnterpriseLicenseEmailDelivery.Sent,
        recipients: addresses,
      };
    }

    let sent: number = 0;
    let failed: number = 0;

    for (const recipient of data.recipients) {
      try {
        const email: PreparedLicenseEmail = await data.build(recipient);

        /*
         * The email holds the recipient's own link to the license page:
         * it is mailed, never logged. Its subject names the company, which
         * is the license's, not a template: it is sent as written.
         */
        const response: HTTPResponse<EmptyResponseData> | HTTPErrorResponse =
          await MailService.sendMail({
            toEmail: new Email(recipient.email),
            subject: email.subject,
            isSubjectLiteral: true,
            templateType: email.templateType,
            vars: email.vars,
          });

        if (response.isSuccess()) {
          sent++;
        } else {
          failed++;
          logger.error(
            `${LOG_PREFIX} the mail service did not take the ${data.activityType} email for license ${data.license.id?.toString()}: ${response instanceof HTTPErrorResponse ? response.message || "unknown error" : "unknown error"}`,
          );
        }
      } catch (err) {
        failed++;
        logger.error(
          `${LOG_PREFIX} could not send the ${data.activityType} email for license ${data.license.id?.toString()}: ${err instanceof Error ? err.message : String(err)}`,
        );
      }
    }

    const delivery: EnterpriseLicenseEmailDelivery =
      LicenseActivity.getDelivery({ sent, failed });

    try {
      await LicenseActivity.finish({ activityId, deliveryStatus: delivery });
    } catch (err) {
      logger.error(
        `${LOG_PREFIX} could not record how the ${data.activityType} email for license ${data.license.id?.toString()} went: ${err instanceof Error ? err.message : String(err)}`,
      );
    }

    return { claimed: true, delivery, recipients: addresses };
  }
}
