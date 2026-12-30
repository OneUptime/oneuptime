import { translationKey } from "../Translator";
import RollingTime from "./RollingTime";

/*
 * HOW A MONITOR'S ROLLING WINDOW IS NAMED: the text each stored value is
 * drawn with, looked up in the reader's language where it is shown - in the
 * monitor form's picker and on the monitor's page.
 *
 * The picker made its options of the enum's values, which are no key by
 * themselves: the windows that a time range names as well ("Past 5 Minutes")
 * were in German, and "Past 10 Minutes" between them in English (#22195).
 */
export const ROLLING_TIME_LABELS: Readonly<Record<RollingTime, string>> = {
  [RollingTime.Past1Minute]: translationKey("Past 1 Minute"),
  [RollingTime.Past5Minutes]: translationKey("Past 5 Minutes"),
  [RollingTime.Past10Minutes]: translationKey("Past 10 Minutes"),
  [RollingTime.Past15Minutes]: translationKey("Past 15 Minutes"),
  [RollingTime.Past30Minutes]: translationKey("Past 30 Minutes"),
  [RollingTime.Past1Hour]: translationKey("Past 1 Hour"),
  [RollingTime.Past2Hours]: translationKey("Past 2 Hours"),
  [RollingTime.Past3Hours]: translationKey("Past 3 Hours"),
  [RollingTime.Past6Hours]: translationKey("Past 6 Hours"),
  [RollingTime.Past12Hours]: translationKey("Past 12 Hours"),
  [RollingTime.Past1Hours]: translationKey("Past 1 Day"),
  [RollingTime.Past2Days]: translationKey("Past 2 Days"),
  [RollingTime.Past3Days]: translationKey("Past 3 Days"),
  [RollingTime.Past7Days]: translationKey("Past 7 Days"),
  [RollingTime.Past14Days]: translationKey("Past 14 Days"),
  [RollingTime.Past30Days]: translationKey("Past 30 Days"),
  [RollingTime.Past60Days]: translationKey("Past 60 Days"),
  [RollingTime.Past90Days]: translationKey("Past 90 Days"),
  [RollingTime.Past180Days]: translationKey("Past 180 Days"),
  [RollingTime.Past365Days]: translationKey("Past 365 Days"),
};
