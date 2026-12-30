import {
  MOST_ON_CALL_LIMIT_MINUTES,
  MOST_ON_CALL_MESSAGES,
} from "Common/Types/OnCallDutyPolicy/OnCallMessageLimit";
import {
  PluralTemplate,
  translationKey,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";

/*
 * ON-CALL DUTY -> SETTINGS -> SMS & CALL LIMITS (issue #14381): how many SMS
 * messages and calls an alert storm may send one person before the rest are
 * held and summed up in one (Common/Types/OnCallDutyPolicy/
 * OnCallMessageLimit). One switch, off until someone turns it on; on, the
 * three numbers it goes by, filled in, and the severities that always get
 * through.
 *
 * React-free, so the card and its tests read these exact strings; every
 * sentence goes through translationKey() so npm run i18n:extract finds it.
 */
export const OnCallMessageLimitsCopy: Readonly<{
  cardTitle: string;
  cardDescription: string;
  switchTitle: string;
  switchOn: string;
  switchOff: string;
  /*
   * While the switch is on and the project has both channels off: with a
   * link to where they are, for someone who may turn them on.
   */
  channelsOff: string;
  channelsOffTurnOn: string;
  limitLabel: string;
  smsLabel: string;
  callsLabel: string;
  windowLabel: string;
  severitiesLabel: string;
  severitiesDescription: string;
  // While no severity is picked, of incidents or of alerts.
  severitiesNone: string;
  incidentSeveritiesLabel: string;
  alertSeveritiesLabel: string;
  severityPlaceholder: string;
}> = {
  cardTitle: translationKey("SMS & Call Limits"),
  cardDescription: translationKey(
    "An alert storm can send one person dozens of SMS messages and calls. Set how many are enough: the rest are held and summed up in one.",
  ),
  switchTitle: translationKey("Limit SMS and calls per person"),
  switchOn: translationKey(
    "Those past the limit are held, and one summary goes out in their place. Escalation, acknowledgement, push, email and chat are not affected.",
  ),
  switchOff: translationKey(
    "Every page sends all of its SMS messages and calls, however many come at once.",
  ),
  channelsOff: translationKey(
    "SMS and phone calls are off in this project, so there is nothing to limit yet.",
  ),
  channelsOffTurnOn: translationKey(
    "SMS and phone calls are off in this project, so there is nothing to limit yet. Turn them on in {{settingsLink}}.",
  ),
  limitLabel: translationKey("Limit for one person"),
  smsLabel: translationKey("SMS"),
  callsLabel: translationKey("Phone Calls"),
  windowLabel: translationKey("Time Window"),
  severitiesLabel: translationKey("Severities that always get through"),
  severitiesDescription: translationKey(
    "Their pages are never held, however many there are.",
  ),
  severitiesNone: translationKey(
    "No severity is picked, so pages of every severity can be held.",
  ),
  incidentSeveritiesLabel: translationKey("Incident Severities"),
  alertSeveritiesLabel: translationKey("Alert Severities"),
  severityPlaceholder: translationKey("None"),
};

// "5 minutes": the time window, as its picker lists it.
const MINUTES: PluralTemplate = {
  one: "{{count}} minute",
  other: "{{count}} minutes",
};

export function getMinutesText(
  minutes: number,
  translator: Translator,
): string {
  return translator.translatePlural(MINUTES, minutes);
}

// How long a held page waits, under the three numbers.
const LONGEST_WAIT: string = translationKey(
  "A held page waits up to {{duration}} for its summary.",
);

export function getLongestWaitText(
  minutes: number,
  translator: Translator,
): string {
  return translator.translateTemplate(LONGEST_WAIT, {
    duration: getMinutesText(minutes, translator),
  });
}

// What each number's picker offers.
export const SMS_LIMIT_CHOICES: ReadonlyArray<number> = [
  1,
  2,
  3,
  5,
  10,
  15,
  20,
  30,
  50,
  MOST_ON_CALL_MESSAGES,
];

export const CALL_LIMIT_CHOICES: ReadonlyArray<number> = [
  1, 2, 3, 5, 10, 15, 20, 30,
];

export const WINDOW_CHOICES_IN_MINUTES: ReadonlyArray<number> = [
  1,
  2,
  5,
  10,
  15,
  MOST_ON_CALL_LIMIT_MINUTES,
];

/*
 * With the one the project has, which can be another when it was set through
 * the API or Terraform.
 */
export function getLimitChoices(
  choices: ReadonlyArray<number>,
  current: number,
): Array<number> {
  return [...new Set<number>([...choices, current])].sort(
    (first: number, second: number): number => {
      return first - second;
    },
  );
}

export const ON_CALL_MESSAGE_LIMITS_TEST_ID: string = "on-call-message-limits";
