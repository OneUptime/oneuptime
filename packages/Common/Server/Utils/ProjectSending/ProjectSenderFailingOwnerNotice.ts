import ProjectNotificationChannelOwnerNotice from "../ProjectNotificationChannelOwnerNotice";
import URL from "../../../Types/API/URL";
import {
  getTwilioErrorCodeAction,
  getTwilioErrorCodeMeaning,
} from "../../../Types/CallAndSMS/TwilioErrorCode";
import ObjectID from "../../../Types/ObjectID";
import ProjectSendingHealthUtil, {
  ProjectTwilioFailing,
} from "../../../Types/ProjectSending/ProjectSendingHealth";
import SafeHtml from "../../../Types/SafeHtml";
import { formatEnglishTime } from "../../../Types/SetupHealth/SetupHealth";
import { PROJECT_NOTIFICATION_CHANNEL_SETTINGS_PAGE } from "../../../Utils/Project/NotificationChannels";

/*
 * WHAT A PROJECT'S OWNERS ARE TOLD WHEN ITS OWN TWILIO CONFIG OR MAIL
 * SERVER STOPS SENDING (#12937): once each time it starts failing
 * (ProjectSendingStatus claims the notice), in OneUptime's words first -
 * what stopped, since when, what it means for the people it was sending
 * to - then the provider's own words as it gave them, and where to put it
 * right: the config's table, which says when it works again.
 *
 * Sent through the server's own email, as every owners' notice is: a
 * failing mail server of the project's would never deliver its own notice.
 */

/*
 * The places of the two tables on Notification Settings, under its More
 * settings: a link to one opens the fold at it (the Dashboard's
 * OwnSendersFold, whose test holds these to it).
 */
export const TWILIO_CONFIG_TABLE_ANCHOR: string = "twilio-config";
export const SMTP_CONFIG_TABLE_ANCHOR: string = "custom-smtp-configs";

// Where each table is, in the words the Dashboard's menus use.
export const TWILIO_CONFIG_TABLE_PATH: string = `${PROJECT_NOTIFICATION_CHANNEL_SETTINGS_PAGE} > More settings > Twilio Config`;
export const SMTP_CONFIG_TABLE_PATH: string = `${PROJECT_NOTIFICATION_CHANNEL_SETTINGS_PAGE} > More settings > Custom SMTP Configs`;

export interface ProjectSenderFailingEmail {
  subject: string;
  // The message, as the HTML the owners' email places it in.
  html: string;
}

const TWILIO_FAILING_WORDS: Readonly<Record<ProjectTwilioFailing, string>> = {
  [ProjectTwilioFailing.SmsAndCalls]:
    "SMS and phone calls through the Twilio config {{config}} of {{project}} have failed since {{time}}, so the SMS and calls sent through it - on-call pages and status page subscribers' included - don't arrive.",
  [ProjectTwilioFailing.Sms]:
    "SMS through the Twilio config {{config}} of {{project}} have failed since {{time}}, so the SMS sent through it - on-call pages and status page subscribers' included - don't arrive.",
  [ProjectTwilioFailing.Calls]:
    "Phone calls through the Twilio config {{config}} of {{project}} have failed since {{time}}, so the calls made through it - on-call pages included - don't arrive.",
};

const SMTP_FAILING_WORDS: string =
  "Email through the SMTP config {{config}} of {{project}} has failed since {{time}}, so the email sent through it - to status page subscribers - doesn't arrive.";

const fill: (template: string, values: Record<string, string>) => string = (
  template: string,
  values: Record<string, string>,
): string => {
  return template.replace(
    /\{\{(\w+)\}\}/g,
    (whole: string, key: string): string => {
      return values[key] ?? whole;
    },
  );
};

export default class ProjectSenderFailingOwnerNotice {
  /*
   * The config's table on the project's Notification Settings, as text -
   * the page's address and its place - or null when the dashboard's
   * address is not configured (no HOST), as for every owners' notice
   * (ProjectNotificationChannelOwnerNotice).
   */
  public static getTableLink(data: {
    projectId: ObjectID;
    anchor: string;
  }): string | null {
    const page: URL | null =
      ProjectNotificationChannelOwnerNotice.getSettingsLink(data.projectId);

    return page ? `${page.toString()}#${data.anchor}` : null;
  }

  public static getTwilioEmail(data: {
    projectId: ObjectID;
    projectName: string;
    configName: string;
    failing: ProjectTwilioFailing;
    failingSince: string;
    lastFailure: string | null;
    errorCode: string | null;
  }): ProjectSenderFailingEmail {
    const meaning: string | null = getTwilioErrorCodeMeaning(data.errorCode);
    const action: string | null = getTwilioErrorCodeAction(data.errorCode);

    const providerWords: string = ProjectSendingHealthUtil.getTwilioWords({
      lastFailure: data.lastFailure,
      errorCode: data.errorCode,
    });

    return {
      subject: `Twilio config ${data.configName} isn't sending for ${data.projectName}`,
      html: ProjectSenderFailingOwnerNotice.getHtml({
        sentence: fill(TWILIO_FAILING_WORDS[data.failing], {
          config: data.configName,
          project: data.projectName,
          time: formatEnglishTime(data.failingSince),
        }),
        advice: [meaning, action].filter(Boolean).join(" "),
        provider: "Twilio",
        providerWords: providerWords,
        tablePath: TWILIO_CONFIG_TABLE_PATH,
        link: ProjectSenderFailingOwnerNotice.getTableLink({
          projectId: data.projectId,
          anchor: TWILIO_CONFIG_TABLE_ANCHOR,
        }),
      }),
    };
  }

  public static getSmtpEmail(data: {
    projectId: ObjectID;
    projectName: string;
    configName: string;
    failingSince: string;
    lastFailure: string | null;
  }): ProjectSenderFailingEmail {
    return {
      subject: `SMTP config ${data.configName} isn't sending for ${data.projectName}`,
      html: ProjectSenderFailingOwnerNotice.getHtml({
        sentence: fill(SMTP_FAILING_WORDS, {
          config: data.configName,
          project: data.projectName,
          time: formatEnglishTime(data.failingSince),
        }),
        advice: "",
        provider: "The mail server",
        providerWords: data.lastFailure || "",
        tablePath: SMTP_CONFIG_TABLE_PATH,
        link: ProjectSenderFailingOwnerNotice.getTableLink({
          projectId: data.projectId,
          anchor: SMTP_CONFIG_TABLE_ANCHOR,
        }),
      }),
    };
  }

  /*
   * The notice as HTML: every value escaped - a config's name, a project's
   * and a provider's words are text, never markup.
   */
  private static getHtml(data: {
    sentence: string;
    advice: string;
    provider: string;
    providerWords: string;
    tablePath: string;
    link: string | null;
  }): string {
    const parts: Array<string> = [SafeHtml.escape(data.sentence)];

    if (data.advice) {
      parts.push(SafeHtml.escape(data.advice));
    }

    if (data.providerWords) {
      parts.push(
        `${SafeHtml.escape(data.provider)} said: ${SafeHtml.escape(data.providerWords)}`,
      );
    }

    const where: string = `Put it right in ${data.tablePath}, where the config's row says when it works again. OneUptime emails you once each time it stops working.`;

    parts.push(SafeHtml.escape(where));

    if (data.link) {
      const link: string = SafeHtml.escape(data.link);

      parts.push(`<a href="${link}">${link}</a>`);
    }

    return parts.join(" <br/> <br/> ");
  }
}
