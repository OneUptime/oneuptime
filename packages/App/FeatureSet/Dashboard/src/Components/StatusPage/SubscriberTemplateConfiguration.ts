import StatusPageSubscriberNotificationEventType from "Common/Types/StatusPage/StatusPageSubscriberNotificationEventType";
import StatusPageSubscriberNotificationMethod from "Common/Types/StatusPage/StatusPageSubscriberNotificationMethod";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";

/*
 * Which custom templates no subscriber ever gets, and what the Dashboard says
 * of them.
 *
 * Some are never used, whatever the page has. Every webhook gets the standard
 * JSON payload, and a confirmation, the welcome after it and a report are
 * filled in from an Email template only. The Dashboard offered to write the
 * others all the same, and nothing said that they did nothing (#20557). It
 * offers them no more, and says so of those that are there.
 *
 * Others wait for the page's own configuration. A linked Email template is
 * used only when the status page sends through its own Custom SMTP, and a
 * linked SMS template only through its own Twilio Config (the senders check
 * smtpConfig and callSmsConfig before they fill a template in); Slack and
 * Microsoft Teams templates need nothing more. The tab used to warn whenever
 * the page had no Custom SMTP or no Twilio Config - nearly every page, linked
 * templates or not, so the warning sat there for nothing. It warns now only
 * when a linked template is one of those that cannot be used.
 */

const EMAIL_TEMPLATES_ONLY: ReadonlyArray<StatusPageSubscriberNotificationEventType> =
  [
    StatusPageSubscriberNotificationEventType.SubscriberSubscriptionConfirmation,
    StatusPageSubscriberNotificationEventType.SubscriberSubscribed,
    StatusPageSubscriberNotificationEventType.SubscriberReport,
  ];

export const WEBHOOK_TEMPLATES_NOT_USED: string = translationKey(
  "Webhook subscribers always get the standard JSON payload, so Webhook templates are not used.",
);

export const ONLY_EMAIL_TEMPLATES_USED: string = translationKey(
  "Only Email templates are used for Subscriber Subscription Confirmation, Subscriber Subscribed and Subscriber Report.",
);

// What a template is for: a channel and an event, undefined where they could not be read.
export interface SubscriberTemplateKind {
  notificationMethod: StatusPageSubscriberNotificationMethod | undefined;
  eventType: StatusPageSubscriberNotificationEventType | undefined;
}

// Why a template of this kind is never used, or null when it can be.
export const getUnusedTemplateReason: (
  template: SubscriberTemplateKind,
) => string | null = (template: SubscriberTemplateKind): string | null => {
  const { notificationMethod, eventType } = template;

  if (notificationMethod === StatusPageSubscriberNotificationMethod.Webhook) {
    return WEBHOOK_TEMPLATES_NOT_USED;
  }

  if (
    notificationMethod &&
    notificationMethod !== StatusPageSubscriberNotificationMethod.Email &&
    eventType &&
    EMAIL_TEMPLATES_ONLY.includes(eventType)
  ) {
    return ONLY_EMAIL_TEMPLATES_USED;
  }

  return null;
};

// The reasons that hold for some of these templates, each once.
export const getUnusedTemplateReasons: (
  templates: ReadonlyArray<SubscriberTemplateKind>,
) => Array<string> = (
  templates: ReadonlyArray<SubscriberTemplateKind>,
): Array<string> => {
  return [WEBHOOK_TEMPLATES_NOT_USED, ONLY_EMAIL_TEMPLATES_USED].filter(
    (reason: string): boolean => {
      return templates.some((template: SubscriberTemplateKind): boolean => {
        return getUnusedTemplateReason(template) === reason;
      });
    },
  );
};

export enum TemplateConfigurationWarning {
  // Linked Email and SMS templates, and neither a Custom SMTP nor a Twilio Config.
  SmtpAndTwilio = "SmtpAndTwilio",
  // A linked Email template, and no Custom SMTP.
  Smtp = "Smtp",
  // A linked SMS template, and no Twilio Config.
  Twilio = "Twilio",
}

export interface TemplateConfigurationState {
  // Each template linked to the status page.
  linkedTemplates: ReadonlyArray<SubscriberTemplateKind>;
  hasCustomSmtp: boolean;
  hasCustomTwilio: boolean;
}

export const getTemplateConfigurationWarning: (
  state: TemplateConfigurationState,
) => TemplateConfigurationWarning | null = (
  state: TemplateConfigurationState,
): TemplateConfigurationWarning | null => {
  // A template that is never used needs no configuration either.
  const isLinked: (
    method: StatusPageSubscriberNotificationMethod,
  ) => boolean = (method: StatusPageSubscriberNotificationMethod): boolean => {
    return state.linkedTemplates.some(
      (template: SubscriberTemplateKind): boolean => {
        return (
          template.notificationMethod === method &&
          !getUnusedTemplateReason(template)
        );
      },
    );
  };

  const emailTemplateUnused: boolean =
    !state.hasCustomSmtp &&
    isLinked(StatusPageSubscriberNotificationMethod.Email);

  const smsTemplateUnused: boolean =
    !state.hasCustomTwilio &&
    isLinked(StatusPageSubscriberNotificationMethod.SMS);

  if (emailTemplateUnused && smsTemplateUnused) {
    return TemplateConfigurationWarning.SmtpAndTwilio;
  }

  if (emailTemplateUnused) {
    return TemplateConfigurationWarning.Smtp;
  }

  if (smsTemplateUnused) {
    return TemplateConfigurationWarning.Twilio;
  }

  return null;
};
