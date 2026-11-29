import OneUptimeDate from "Common/Types/Date";
import {
  CLOCK_FORMATS,
  ClockFormat,
  getUserChosenClock,
  UserWithClock,
} from "Common/Types/UserClock";
import { DropdownOption } from "Common/UI/Components/Dropdown/Dropdown";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";

/*
 * THE CLOCKS A PERSON CAN CHOOSE, AS USER PROFILE NAMES THEM (#10304).
 *
 * Automatic is the picker's empty value, its placeholder: the browser's
 * clock, as every time followed before there was a choice. Each clock is
 * named with the time it writes, in the reader's language and on that
 * clock - "12-hour (5:14 PM)", "24-hour (17:14)"; "12-Stunden (5:14 PM)",
 * "24-Stunden (17:14)" in German, "12시간제 (오후 5:14)" in Korean,
 * "۱۲ ساعته (۵:۱۴ ب.ظ.)" in Persian - so a reader sees what each choice
 * looks like before they make it.
 */
export const USER_CLOCK_COPY: {
  title: string;
  automatic: string;
  twelveHour: string;
  twentyFourHour: string;
  description: string;
} = {
  title: translationKey("Time Format"),
  automatic: translationKey("Automatic (from your browser)"),
  twelveHour: translationKey("12-hour ({{time}})"),
  twentyFourHour: translationKey("24-hour ({{time}})"),
  description: translationKey(
    "The Dashboard and what OneUptime sends you use this format, on every browser. Automatic follows your browser, and is 12-hour in messages.",
  ),
};

/*
 * The moment each clock shows itself with: 5:14 in the afternoon, the
 * issue's "5:14 PM" and "17:14". Written in UTC, so it reads 5:14 whatever
 * the reader's own zone.
 */
const EXAMPLE_TIME: Date = new Date(Date.UTC(2026, 0, 1, 17, 14));

// The time `clock` writes, in the reader's language: "5:14 PM", "17:14".
export const getUserClockExample: (clock: ClockFormat) => string = (
  clock: ClockFormat,
): string => {
  return OneUptimeDate.getTimeStringInTimezone(EXAMPLE_TIME, {
    timezone: "UTC",
    use12HourFormat: clock === ClockFormat.TwelveHour,
  });
};

// A clock as the picker and the profile name it: "24-hour (17:14)".
export const getUserClockLabel: (
  translator: Translator,
  clock: ClockFormat,
) => string = (translator: Translator, clock: ClockFormat): string => {
  return translator.translateTemplate(
    clock === ClockFormat.TwelveHour
      ? USER_CLOCK_COPY.twelveHour
      : USER_CLOCK_COPY.twentyFourHour,
    { time: getUserClockExample(clock) },
  );
};

/*
 * What a person's profile says of their clock: the clock they chose, or
 * Automatic for none.
 */
export const getUserClockText: (
  translator: Translator,
  user: UserWithClock | null | undefined,
) => string = (
  translator: Translator,
  user: UserWithClock | null | undefined,
): string => {
  const clock: ClockFormat | null = getUserChosenClock(user);

  return clock
    ? getUserClockLabel(translator, clock)
    : translator.translateText(USER_CLOCK_COPY.automatic) ||
        USER_CLOCK_COPY.automatic;
};

/*
 * Every clock a person can choose, as the profile's picker offers them:
 * named already in the reader's words, so drawn as given and read the
 * page's way.
 */
export const getUserClockOptions: (
  translator: Translator,
) => Array<DropdownOption> = (
  translator: Translator,
): Array<DropdownOption> => {
  return CLOCK_FORMATS.map((clock: ClockFormat): DropdownOption => {
    return {
      value: clock,
      label: getUserClockLabel(translator, clock),
      isUserContent: true,
      isInPageDirection: true,
    };
  });
};
