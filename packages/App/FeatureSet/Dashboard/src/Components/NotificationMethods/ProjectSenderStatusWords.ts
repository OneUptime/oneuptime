import { ProjectTwilioFailing } from "Common/Types/ProjectSending/ProjectSendingHealth";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";

/*
 * HOW A PROJECT'S OWN TWILIO CONFIG OR MAIL SERVER IS DOING, ON ITS ROW
 * (#12937).
 *
 * Each config keeps how the messages sent through it went
 * (Types/ProjectSending/ProjectSendingHealth): the Twilio Config and Custom
 * SMTP Configs tables say it in a Status column - failing since when, and
 * what that stops, in OneUptime's words first; what Twilio or the mail
 * server said folded under Details (OtherSystemDetails). Only the project's
 * owners and admins read the column: the provider's words are theirs.
 *
 * React-free, so the tables and the tests read the same words.
 */

export const PROJECT_SENDER_STATUS_WORDS: Readonly<{
  failing: string;
  working: string;
  untested: string;
  lastSent: string;
  untestedDescription: string;
  twilioFailing: Readonly<Record<ProjectTwilioFailing, string>>;
  smtpFailing: string;
}> = {
  failing: translationKey("Failing"),
  working: translationKey("Working"),
  untested: translationKey("Untested"),
  lastSent: translationKey("Last sent {{time}}."),
  untestedDescription: translationKey(
    "Says how it is doing once a message goes out through it.",
  ),
  twilioFailing: {
    [ProjectTwilioFailing.SmsAndCalls]: translationKey(
      "SMS and calls through it have failed since {{time}}, so they don't arrive.",
    ),
    [ProjectTwilioFailing.Sms]: translationKey(
      "SMS through it have failed since {{time}}, so they don't arrive.",
    ),
    [ProjectTwilioFailing.Calls]: translationKey(
      "Calls through it have failed since {{time}}, so they don't arrive.",
    ),
  },
  smtpFailing: translationKey(
    "Email through it has failed since {{time}}, so it doesn't arrive.",
  ),
};
