/*
 * THE CLOCK ONEUPTIME WRITES A PERSON'S TIMES ON (#10304).
 *
 * Every time of day OneUptime draws follows the reader's clock
 * (OneUptimeDate.getUserPrefers12HourFormat), and that clock was the
 * browser's: the one its resolved locale reports, which follows the
 * operating system's region. Chromium ignores macOS's and Windows' own
 * "24-Hour Time" switch, so someone in the US with it on still read
 * "5:14 PM", and someone reading a German page in a browser set to US
 * English read it too.
 *
 * A person's clock is now part of their account (User.clockFormat), next
 * to their time zone and language:
 *
 *   - set on User Profile, Basic Info's Time Format;
 *   - the Dashboard and the Admin Dashboard write every time on it, their
 *     charts' time axes and their time pickers too
 *     (OneUptimeDate.setUserClock, UserUtil.initializeUserClock);
 *   - the emails and messages OneUptime writes for them take it too
 *     (OneUptimeDate.getPrefers12HourFormatFor).
 *
 * A person who never chose one has none: Automatic. The Dashboard then
 * follows their browser, as it always did, and what OneUptime sends them
 * reads 12-hour, as it always did. Nothing changes for anybody until they
 * choose. Status pages and public dashboards are read by visitors with no
 * account, so they follow the browser there whatever the setting.
 *
 * Pure, with no Node, browser or database APIs.
 */

export enum ClockFormat {
  TwelveHour = "12-hour",
  TwentyFourHour = "24-hour",
}

// Every clock a person can choose, in the order User Profile offers them.
export const CLOCK_FORMATS: ReadonlyArray<ClockFormat> = [
  ClockFormat.TwelveHour,
  ClockFormat.TwentyFourHour,
];

/*
 * What somebody is told who sets a clock OneUptime does not have (through
 * the API): the ones it takes.
 */
export const UNSUPPORTED_USER_CLOCK_MESSAGE: string = `Time Format must be one of: ${CLOCK_FORMATS.join(", ")}. Leave it empty for Automatic, which follows the browser.`;

export interface UserWithClock {
  clockFormat?: string | null | undefined;
}

/*
 * "12-hour", "24-hour", and the ways a person or a script writes them:
 * "12", "24h", "24 Hour", " 12-HOUR ". Nothing else names a clock.
 */
const CLOCK_TEXT: RegExp = /^(12|24)(?:\s*-?\s*(?:h|hr|hrs|hour|hours))?$/i;

/*
 * The clock `value` names, or null when it names none - nothing, an empty
 * text, or anything that is not a clock. A value stored or saved before
 * (the database, the browser's storage) is read with this, so a stale or
 * mistyped one is Automatic rather than a broken page.
 */
export const toClockFormat: (value: unknown) => ClockFormat | null = (
  value: unknown,
): ClockFormat | null => {
  if (typeof value !== "string") {
    return null;
  }

  const match: RegExpMatchArray | null = value.trim().match(CLOCK_TEXT);

  if (!match) {
    return null;
  }

  return match[1] === "12"
    ? ClockFormat.TwelveHour
    : ClockFormat.TwentyFourHour;
};

/*
 * A clock somebody gives a person, as it is stored: one of the clocks
 * ("24h" is "24-hour"), null for none (an empty value - Automatic), and
 * undefined when it names no clock - which the write is refused for.
 */
export const normalizeUserClockToStore: (
  clock: unknown,
) => ClockFormat | null | undefined = (
  clock: unknown,
): ClockFormat | null | undefined => {
  if (clock === null || clock === undefined) {
    return null;
  }

  if (typeof clock !== "string") {
    return undefined;
  }

  if (!clock.trim()) {
    return null;
  }

  return toClockFormat(clock) || undefined;
};

// The clock a person chose, or null for Automatic.
export const getUserChosenClock: (
  user: UserWithClock | null | undefined,
) => ClockFormat | null = (
  user: UserWithClock | null | undefined,
): ClockFormat | null => {
  return toClockFormat(user?.clockFormat);
};

/*
 * Whether `clock` is the 12-hour one: true or false for a clock chosen,
 * null for none, which the caller reads as the browser's - or as the
 * clock its writer keeps when nobody chose (OneUptimeDate).
 */
export const isTwelveHourClock: (
  clock: ClockFormat | null | undefined,
) => boolean | null = (
  clock: ClockFormat | null | undefined,
): boolean | null => {
  if (clock === ClockFormat.TwelveHour) {
    return true;
  }

  if (clock === ClockFormat.TwentyFourHour) {
    return false;
  }

  return null;
};
