import Incident from "../../../Models/DatabaseModels/Incident";
import StatusPage from "../../../Models/DatabaseModels/StatusPage";
import StatusPageSubscriberNotificationTemplate from "../../../Models/DatabaseModels/StatusPageSubscriberNotificationTemplate";
import Hostname from "../../../Types/API/Hostname";
import Protocol from "../../../Types/API/Protocol";
import URL from "../../../Types/API/URL";
import OneUptimeDate from "../../../Types/Date";
import { EmailEnvelope } from "../../../Types/Email/EmailMessage";
import EmailTemplateType from "../../../Types/Email/EmailTemplateType";
import BadDataException from "../../../Types/Exception/BadDataException";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import { removeOpenStackReachFromDescription } from "../../../Types/OpenStack/OpenStackBlastRadius";
import StatusPageSubscriberNotificationEventType from "../../../Types/StatusPage/StatusPageSubscriberNotificationEventType";
import StatusPageSubscriberNotificationMethod from "../../../Types/StatusPage/StatusPageSubscriberNotificationMethod";
import EmailColorUtil from "../../../Utils/Email/EmailColorUtil";
import EmailPreheaderUtil from "../../../Utils/Email/EmailPreheaderUtil";
import Color from "../../../Types/Color";
import StateChangeNoteMessage from "../../../Types/StatusPage/StateChangeNoteMessage";
import { StateListType } from "../../../Utils/StateOrder";
import {
  SubscriberEmailTemplateChoice,
  SubscriberEmailTemplateChoiceReason,
} from "../../../Types/StatusPage/SubscriberNotificationPreview";
import { Service as StatusPageServiceType } from "../../Services/StatusPageService";
import StatusPageSubscriberNotificationTemplateService, {
  Service as StatusPageSubscriberNotificationTemplateServiceClass,
  SubscriberNotificationEmailBodyTemplateVariables,
} from "../../Services/StatusPageSubscriberNotificationTemplateService";
import IncidentTemplateVariableBuilder, {
  IncidentStatusPageTemplateVariables,
  IncidentTemplateVariables,
} from "./IncidentTemplateVariableBuilder";
import StatusPageEmailLogo from "./StatusPageEmailLogo";
import SubscriberLanguage from "./SubscriberLanguage";
import SubscriberMessageText, {
  SubscriberEmailText,
} from "./SubscriberMessageText";
import SubscriberTemplateValues from "./SubscriberTemplateValues";
import { writeInLanguage } from "../ServerTranslation";
import {
  DEFAULT_READER_LANGUAGE,
  toReaderLanguage,
} from "../../../Types/ReaderLanguage";
import { translationKey, Translator } from "../../../Types/Translator";

/*
 * The email a status page's subscribers get about an incident - its subject
 * and its body, from the page's custom template or the default one - for the
 * 'incident created' and public note (posted and updated) notifications.
 *
 * The one code path for it. The subscriber jobs send what this builds
 * (Workers/Jobs/Incident/SendNotificationToSubscribers and
 * Workers/Jobs/IncidentPublicNote/SendNotificationToSubscribers), and "Preview
 * notification" and "Send test to me" show and send the same thing
 * (Notification/API/SubscriberNotificationPreview), rendered by the same
 * mailer (Notification MailService.render). A preview therefore cannot show
 * one email while subscribers are sent another.
 *
 * It builds on what the jobs already share, rather than repeating it:
 *
 *   - IncidentTemplateVariableBuilder for the values, in each channel's
 *     format (buildTemplateVariables reads them for an event), and
 *   - SubscriberNotificationTemplateCompiler, through the template service,
 *     for a custom template: compileEmailBodyTemplate for the body, which
 *     escapes every plain value, and compileTemplate for the subject.
 *
 * The page's custom email template is used only when it has a body and the
 * page sends through its own SMTP server, as the jobs have always done;
 * templateChoice says which email the page's subscribers get, and why.
 *
 * Building an email has no side effects. Sending one does: the custom field
 * values it carries are recorded for the incident feed, and a Rich text
 * field's inline images are made public so the recipient can load them. So a
 * job calls recordSending before each message goes out, and a preview never
 * does - previewing an email must not publish anything.
 *
 * A default email is written in its subscriber's language (forSubscriber's
 * language, SubscriberLanguage): its subject, its template's own words
 * (the envelope's language) and OneUptime's default names of the
 * incident's severity and state. A preview is written in the page's default
 * language, which every subscriber without a language of their own reads.
 * A custom template is the team's own, and reads as it always did.
 */

// Which notification the email is for.
export enum SubscriberIncidentEmailEvent {
  IncidentCreated = "IncidentCreated",
  IncidentPublicNoteCreated = "IncidentPublicNoteCreated",
  IncidentPublicNoteUpdated = "IncidentPublicNoteUpdated",
}

interface SubscriberIncidentEmailCopy {
  // The custom templates this event's email is looked up by.
  templateEventType: StatusPageSubscriberNotificationEventType;
  // The default email's template.
  defaultTemplateType: EmailTemplateType;
  // The default email's subject, {{title}} the incident's title.
  defaultSubject: string;
  // A custom template's subject when it has none of its own.
  customTemplateSubject: string;
}

const EMAIL_COPY: Record<
  SubscriberIncidentEmailEvent,
  SubscriberIncidentEmailCopy
> = {
  [SubscriberIncidentEmailEvent.IncidentCreated]: {
    templateEventType:
      StatusPageSubscriberNotificationEventType.SubscriberIncidentCreated,
    defaultTemplateType: EmailTemplateType.SubscriberIncidentCreated,
    defaultSubject: SubscriberEmailText.incidentSubject,
    customTemplateSubject: SubscriberEmailText.incidentSubject,
  },
  [SubscriberIncidentEmailEvent.IncidentPublicNoteCreated]: {
    templateEventType:
      StatusPageSubscriberNotificationEventType.SubscriberIncidentNoteCreated,
    defaultTemplateType: EmailTemplateType.SubscriberIncidentNoteCreated,
    defaultSubject: translationKey("[Update Incident] {{title}}"),
    customTemplateSubject: translationKey("[Incident Update] {{title}}"),
  },
  [SubscriberIncidentEmailEvent.IncidentPublicNoteUpdated]: {
    templateEventType:
      StatusPageSubscriberNotificationEventType.SubscriberIncidentNoteUpdated,
    defaultTemplateType: EmailTemplateType.SubscriberIncidentNoteUpdated,
    defaultSubject: translationKey("[Incident Note Updated] {{title}}"),
    customTemplateSubject: translationKey("[Incident Note Updated] {{title}}"),
  },
};

// One subscriber's email, ready for the mailer.
export interface SubscriberIncidentEmail {
  // The subject as it is sent: final text, never compiled again.
  subject: string;
  /*
   * Everything the mailer takes but the recipient: the template and its
   * variables, and the subject. MailService.sendMail sends it (with toEmail
   * added) and Notification MailService.render renders it.
   */
  envelope: EmailEnvelope;
}

/*
 * The state the incident moved to, for a public note posted with that state
 * change (IncidentPublicNote.postedWithIncidentState). The note is then the
 * one message subscribers get about the change, so its 'posted' email names
 * the state: in the subject, the way the state change email did, and in a
 * Status row (StateChangeNoteMessage). Left out for a note posted on its
 * own, and for every other email, which read as they always have.
 */
export interface SubscriberIncidentNoteStateChange {
  name: string;
  // Paints the state in its own colour when it has a usable one.
  color?: Color | string | null | undefined;
}

// One status page's email, before it is addressed to anyone.
export interface SubscriberIncidentStatusPageEmail {
  // Which email the page's subscribers get, and why.
  templateChoice: SubscriberEmailTemplateChoice;
  /*
   * The email one subscriber gets: the page's email, with the subscriber's
   * own unsubscribe link, in their language (SubscriberLanguage) - the
   * page's default language when none is given. Pure: it can be called for a
   * preview.
   */
  forSubscriber: (data: {
    unsubscribeUrl: string;
    language?: string | undefined;
  }) => SubscriberIncidentEmail;
  /*
   * An email is about to go out: records the custom field values it carries
   * (for the incident feed) and makes their inline images public. Awaited
   * before each send. Never called for a preview. Never throws.
   */
  recordSending: () => Promise<void>;
}

export default class SubscriberIncidentEmailBuilder {
  /**
   * The values every message of this event is filled with, on every
   * channel, read once per send (IncidentTemplateVariableBuilder).
   *
   * The incident needs projectId, title, incidentSeverity.name, labels.name
   * and customFields; a public note's also currentIncidentState.name.
   * statusPages are the pages the send reaches, which name
   * {{affectedStatusPages}}. A public note's event takes the note and when
   * it says it was posted - an update reads it fresh from the row, and only a
   * note with none falls back to now.
   *
   * {{incidentState}} is the incident's state right now, except on the
   * 'posted' email of a note posted with a state change, where it is the
   * state that change moved to (stateChange): the state the note is about.
   */
  public static async buildTemplateVariables(data: {
    event: SubscriberIncidentEmailEvent;
    incident: Incident;
    statusPages: Array<StatusPage>;
    note?:
      | {
          text: string | null | undefined;
          postedAt: Date | null | undefined;
          stateChange?: SubscriberIncidentNoteStateChange | undefined;
        }
      | undefined;
  }): Promise<IncidentTemplateVariables> {
    if (data.event === SubscriberIncidentEmailEvent.IncidentCreated) {
      return IncidentTemplateVariableBuilder.build({
        incident: data.incident,
        statusPages: data.statusPages,
        markdownVariables: {
          // What a cloud's failure reaches is for the team: see OPENSTACK_REACH_HEADING.
          incidentDescription: removeOpenStackReachFromDescription(
            data.incident.description,
          ),
        },
      });
    }

    const stateChange: SubscriberIncidentNoteStateChange | undefined =
      this.getNoteStateChange(data.event, data.note?.stateChange);

    return IncidentTemplateVariableBuilder.build({
      incident: data.incident,
      statusPages: data.statusPages,
      markdownVariables: {
        note: data.note?.text,
      },
      /*
       * OneUptime's words, written in each page's language for its custom
       * templates (SubscriberTemplateValues): the state's default name and
       * the date.
       */
      textVariables: {
        incidentState: SubscriberTemplateValues.stateName(
          StateListType.IncidentState,
          stateChange?.name || data.incident.currentIncidentState?.name || "",
        ),
        postedAt: SubscriberTemplateValues.date(
          data.note?.postedAt || OneUptimeDate.getCurrentDate(),
        ),
      },
    });
  }

  /*
   * The state change a note's email names: only the 'posted' email of a note
   * posted with one, and only a state with a name.
   */
  public static getNoteStateChange(
    event: SubscriberIncidentEmailEvent,
    stateChange: SubscriberIncidentNoteStateChange | null | undefined,
  ): SubscriberIncidentNoteStateChange | undefined {
    if (
      event !== SubscriberIncidentEmailEvent.IncidentPublicNoteCreated ||
      !stateChange ||
      !stateChange.name ||
      !stateChange.name.trim()
    ) {
      return undefined;
    }

    return stateChange;
  }

  /*
   * The incident on the status page, or the status page itself for an
   * incident that has no id yet (one being previewed before it is declared).
   */
  public static getDetailsUrl(data: {
    statusPageUrl: string;
    incidentId: ObjectID | null | undefined;
  }): string {
    return data.incidentId && data.statusPageUrl
      ? URL.fromString(data.statusPageUrl)
          .addRoute(`/incidents/${data.incidentId.toString()}`)
          .toString()
      : data.statusPageUrl;
  }

  /*
   * Which email a page's subscribers get: its custom template only when the
   * template has a body and the page sends through its own SMTP server.
   */
  public static chooseTemplate(data: {
    emailTemplate: StatusPageSubscriberNotificationTemplate | null;
    statusPage: StatusPage;
  }): SubscriberEmailTemplateChoice {
    const customTemplateName: string | undefined =
      data.emailTemplate?.templateName || undefined;

    if (!data.emailTemplate) {
      return {
        usesCustomTemplate: false,
        reason: SubscriberEmailTemplateChoiceReason.NoCustomTemplate,
      };
    }

    if (!data.emailTemplate.templateBody) {
      return {
        usesCustomTemplate: false,
        reason: SubscriberEmailTemplateChoiceReason.CustomTemplateIsEmpty,
        customTemplateName: customTemplateName,
      };
    }

    if (!data.statusPage.smtpConfig) {
      return {
        usesCustomTemplate: false,
        reason:
          SubscriberEmailTemplateChoiceReason.CustomTemplateNeedsCustomSmtp,
        customTemplateName: customTemplateName,
      };
    }

    return {
      usesCustomTemplate: true,
      reason: SubscriberEmailTemplateChoiceReason.CustomTemplate,
      customTemplateName: customTemplateName,
    };
  }

  /**
   * One status page's email for this event. Looks up the page's custom
   * email template for the event; everything else comes in: the values
   * (buildTemplateVariables, then forStatusPage for this page), the page's
   * URL and the incident's details URL on it (getDetailsUrl), and the
   * instance's host and protocol for the logo.
   *
   * The page needs what StatusPageSubscriberService.
   * getStatusPagesToSendNotification reads: its names, its logo with the
   * logo's project (STATUS_PAGE_EMAIL_LOGO_SELECT),
   * isPublicStatusPage, smtpConfig and the footer text columns. The default
   * email paints the severity in its own colour when the incident was read
   * with incidentSeverity.color; without it the severity stays plain text.
   *
   * The 'posted' email of a note posted with a state change (stateChange)
   * names the state: the subject the state change email had, and a Status
   * row in the default email, in the state's own colour.
   */
  public static async forStatusPage(data: {
    event: SubscriberIncidentEmailEvent;
    incident: Incident;
    incidentTemplateVariables: IncidentTemplateVariables;
    statusPage: StatusPage;
    statusPageUrl: string;
    detailsUrl: string;
    pageTemplateVariables: IncidentStatusPageTemplateVariables;
    host: Hostname;
    httpProtocol: Protocol;
    stateChange?: SubscriberIncidentNoteStateChange | undefined;
  }): Promise<SubscriberIncidentStatusPageEmail> {
    const copy: SubscriberIncidentEmailCopy = EMAIL_COPY[data.event];
    const stateChange: SubscriberIncidentNoteStateChange | undefined =
      this.getNoteStateChange(data.event, data.stateChange);
    const statusPage: StatusPage = data.statusPage;
    const incidentTemplateVariables: IncidentTemplateVariables =
      data.incidentTemplateVariables;
    const pageTemplateVariables: IncidentStatusPageTemplateVariables =
      data.pageTemplateVariables;
    const incidentTitle: string = data.incident.title || "";

    if (!statusPage.id) {
      throw new BadDataException(
        "Cannot build a status page's subscriber email without its id.",
      );
    }

    const emailTemplate: StatusPageSubscriberNotificationTemplate | null =
      await StatusPageSubscriberNotificationTemplateService.getTemplateForStatusPage(
        {
          statusPageId: statusPage.id,
          eventType: copy.templateEventType,
          notificationMethod: StatusPageSubscriberNotificationMethod.Email,
        },
      );

    const templateChoice: SubscriberEmailTemplateChoice = this.chooseTemplate({
      emailTemplate: emailTemplate,
      statusPage: statusPage,
    });

    // The language a subscriber with none of their own reads.
    const pageLanguage: string =
      SubscriberLanguage.getStatusPageLanguage(statusPage);

    if (templateChoice.usesCustomTemplate) {
      return {
        templateChoice: templateChoice,
        forSubscriber: (subscriber: {
          unsubscribeUrl: string;
          language?: string | undefined;
        }): SubscriberIncidentEmail => {
          /*
           * The body is HTML (BlankTemplate wraps nothing around it), so its
           * plain values are escaped; the subject is text, and gets them as
           * written.
           */
          const emailBodyTemplateVariables: SubscriberNotificationEmailBodyTemplateVariables =
            {
              ...pageTemplateVariables.emailBody,
              unsubscribeUrl: subscriber.unsubscribeUrl,
            };
          const plainTextTemplateVariables: Record<string, string> = {
            ...pageTemplateVariables.plainText,
            unsubscribeUrl: subscriber.unsubscribeUrl,
          };

          const compiledBody: string =
            StatusPageSubscriberNotificationTemplateServiceClass.compileEmailBodyTemplate(
              emailTemplate!.templateBody!,
              emailBodyTemplateVariables,
            );
          /*
           * A template with no subject of its own gets OneUptime's, in the
           * subscriber's language.
           */
          const compiledSubject: string = emailTemplate!.emailSubject
            ? StatusPageSubscriberNotificationTemplateServiceClass.compileTemplate(
                emailTemplate!.emailSubject,
                plainTextTemplateVariables,
              )
            : writeInLanguage(
                subscriber.language || pageLanguage,
                (translator: Translator): string => {
                  return stateChange
                    ? StateChangeNoteMessage.getIncidentCustomTemplateEmailSubject(
                        {
                          stateName: stateChange.name,
                          incidentTitle: incidentTitle,
                          translator: translator,
                        },
                      )
                    : translator.translateTemplate(copy.customTemplateSubject, {
                        title: incidentTitle,
                      });
                },
              );

          return {
            subject: compiledSubject,
            envelope: {
              templateType: EmailTemplateType.BlankTemplate,
              vars: {
                body: compiledBody,
              },
              subject: compiledSubject,
              isSubjectLiteral: true,
            },
          };
        },
        recordSending: async (): Promise<void> => {
          await incidentTemplateVariables.recordFieldsUsedBy([
            emailTemplate!.templateBody,
            emailTemplate!.emailSubject,
          ]);
        },
      };
    }

    // The default email's subject, in the subscriber's language.
    const getSubject: (translator: Translator) => string = (
      translator: Translator,
    ): string => {
      return stateChange
        ? StateChangeNoteMessage.getIncidentEmailSubject({
            stateName: stateChange.name,
            incidentTitle: incidentTitle,
            translator: translator,
          })
        : translator.translateTemplate(copy.defaultSubject, {
            title: incidentTitle,
          });
    };

    // What the default email reads that does not vary per subscriber.
    const pageVars: JSONObject = {
      statusPageName:
        IncidentTemplateVariableBuilder.getStatusPageName(statusPage),
      statusPageUrl: data.statusPageUrl,
      detailsUrl: data.detailsUrl,
      // "" when the page's logo route would not serve its logo.
      logoUrl: StatusPageEmailLogo.getLogoUrl({
        statusPage: statusPage,
        host: data.host,
        httpProtocol: data.httpProtocol,
      }),
      isPublicStatusPage: statusPage.isPublicStatusPage ? "true" : "false",
      // Every name escaped, "<br/>" between groups: for the raw slot.
      resourcesAffected: pageTemplateVariables.resourcesAffectedHtml,
      incidentSeverity: data.incident.incidentSeverity?.name || " - ",
      // The severity's dot and name colours, when it has a usable colour.
      ...EmailColorUtil.getTemplateVariables(
        "incidentSeverity",
        data.incident.incidentSeverity?.color,
      ),
      incidentTitle: incidentTitle,
      // The fields marked "Include in Subscriber Notifications".
      customFieldRows:
        pageTemplateVariables.customFieldRows as unknown as JSONObject,
      subscriberEmailNotificationFooterText:
        StatusPageServiceType.getSubscriberEmailFooterText(statusPage),
    };

    /*
     * The state a note posted with a state change moved the incident to, in
     * its own colour: the template's Status row shows only when it is set.
     */
    if (stateChange) {
      pageVars["incidentState"] = stateChange.name;

      Object.assign(
        pageVars,
        EmailColorUtil.getTemplateVariables("incidentState", stateChange.color),
      );
    }

    // The event's own content, rendered from Markdown once per send.
    if (data.event === SubscriberIncidentEmailEvent.IncidentCreated) {
      pageVars["incidentDescription"] =
        incidentTemplateVariables.getMarkdownVariable(
          "incidentDescription",
        ).html;
    } else {
      pageVars["note"] =
        incidentTemplateVariables.getMarkdownVariable("note").html;
    }

    return {
      templateChoice: templateChoice,
      forSubscriber: (subscriber: {
        unsubscribeUrl: string;
        language?: string | undefined;
      }): SubscriberIncidentEmail => {
        const language: string = toReaderLanguage(
          subscriber.language || pageLanguage,
        );

        return writeInLanguage(
          language,
          (translator: Translator): SubscriberIncidentEmail => {
            const subject: string = getSubject(translator);

            /*
             * OneUptime's default names of the severity and the state, in
             * the subscriber's language; a project's own as written.
             */
            const namesInLanguage: JSONObject = {
              incidentSeverity: data.incident.incidentSeverity?.name
                ? SubscriberMessageText.nameInLanguage(
                    translator,
                    StateListType.IncidentSeverity,
                    data.incident.incidentSeverity.name,
                  )
                : " - ",
            };

            if (stateChange) {
              namesInLanguage["incidentState"] =
                SubscriberMessageText.nameInLanguage(
                  translator,
                  StateListType.IncidentState,
                  stateChange.name,
                );
            }

            const preheader: string = EmailPreheaderUtil.build([
              namesInLanguage["incidentState"] as string | undefined,
              namesInLanguage["incidentSeverity"] as string | undefined,
              pageTemplateVariables.plainText["resourcesAffected"],
              data.event === SubscriberIncidentEmailEvent.IncidentCreated
                ? incidentTemplateVariables.getMarkdownVariable(
                    "incidentDescription",
                  ).plainText
                : incidentTemplateVariables.getMarkdownVariable("note")
                    .plainText,
              pageVars["statusPageName"] as string | undefined,
            ]);

            return {
              subject: subject,
              envelope: {
                templateType: copy.defaultTemplateType,
                vars: {
                  ...pageVars,
                  ...namesInLanguage,
                  preheader: preheader,
                  unsubscribeUrl: subscriber.unsubscribeUrl,
                } as EmailEnvelope["vars"],
                subject: subject,
                isSubjectLiteral: true,
                // The template's own words, in the subscriber's language.
                ...(language !== DEFAULT_READER_LANGUAGE
                  ? { language: language }
                  : {}),
              },
            };
          },
        );
      },
      recordSending: async (): Promise<void> => {
        await incidentTemplateVariables.recordIncludedFieldsSent();
      },
    };
  }
}
