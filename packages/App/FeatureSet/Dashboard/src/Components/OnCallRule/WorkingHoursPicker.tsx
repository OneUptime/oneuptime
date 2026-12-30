import { JSONObject } from "Common/Types/JSON";
import RestrictionTimes, {
  RestrictionType,
} from "Common/Types/OnCallDutyPolicy/RestrictionTimes";
import WorkingHours, {
  DEFAULT_WORKDAY_END_HOUR,
  DEFAULT_WORKDAY_START_HOUR,
  SimpleWorkingHours,
} from "Common/Types/OnCallDutyPolicy/WorkingHours";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";
import RestrictionTimesFieldElement, {
  WINDOW_TO_CHECK_NOTE_CLASS_NAME,
  getWindowToCheckNote,
} from "../OnCallPolicy/OnCallScheduleLayer/RestrictionTimesFieldElement";
import { WindowToCheck } from "Common/Types/OnCallDutyPolicy/WeeklyWindowDays";
import HoursOnDays, { HOURS_WEEKDAYS } from "./HoursOnDays";

/*
 * THE WORKING HOURS OF AN ON-CALL RULE: THE DAYS, AND FROM WHEN UNTIL WHEN.
 *
 * What most people mean by working hours is the same hours on the days they
 * work, so that is what this asks: the days, a start and an end time
 * (HoursOnDays). Hours that end earlier than they begin end the next day.
 * The rule keeps them as a schedule layer's restriction times on its zone's
 * clock (WorkingHours.fromSimpleHours), which is what decides when it pages.
 *
 * Hours that are not the same on every day picked - kept through the API,
 * different on Fridays - open in a schedule layer's own editor, which says
 * any hours, rather than being changed by being shown here.
 */

// For the fallback editor: the line under the hours, and its Add button.
export const WORKING_HOURS_TIMEZONE_NOTE: string = translationKey(
  "These times are in {{timezone}}.",
);
export const ADD_WORKING_HOURS_TITLE: string =
  translationKey("Add Working Hours");

/*
 * Under hours with a window whose times fall on other days than it names
 * (#11522), which the upgrade left as it is: it is on the days shown, and
 * a save that leaves it as it is keeps it there. Picking days, or any
 * time, saves every window on the days picked. An on-call rule's and a
 * criteria's alike, so it names neither.
 */
export const WORKING_HOURS_WINDOW_TO_CHECK_NOTE: string = translationKey(
  "Saved as {{startDay}} to {{endDay}}, but on the days shown, which its times fall on in {{timezone}}. Pick the days you mean, then save.",
);

export const WORKING_HOURS_PICKER_TEST_ID: string = "working-hours-picker";
export const WORKING_HOURS_WINDOW_TO_CHECK_TEST_ID: string =
  "working-hours-window-to-check";

const pad: (value: number) => string = (value: number): string => {
  return value < 10 ? `0${value}` : `${value}`;
};

// What the picker starts on when the rule has no hours yet.
export const DEFAULT_SIMPLE_WORKING_HOURS: SimpleWorkingHours = {
  days: [...HOURS_WEEKDAYS],
  from: `${pad(DEFAULT_WORKDAY_START_HOUR)}:00`,
  to: `${pad(DEFAULT_WORKDAY_END_HOUR)}:00`,
};

export interface ComponentProps {
  value?: RestrictionTimes | JSONObject | null | undefined;
  // The zone the hours are in: the rule's.
  timezone?: string | undefined;
  onChange?: ((value: RestrictionTimes) => void) | undefined;
  error?: string | undefined;
}

/*
 * The hours as the picker shows them: the same hours on the days picked
 * (WorkingHours.toSimpleHours), or what a rule with no hours yet starts on.
 * Hours the picker was left at that never open - no day picked, an end at
 * the start - are shown as they were left, to be put right. Null for hours
 * the picker cannot show: different hours on different days.
 */
export const readSimpleWorkingHours: (
  value: RestrictionTimes | JSONObject | null | undefined,
  timezone: string | undefined,
) => SimpleWorkingHours | null = (
  value: RestrictionTimes | JSONObject | null | undefined,
  timezone: string | undefined,
): SimpleWorkingHours | null => {
  // A zone not picked yet reads the hours on UTC's clock, to tell their shape.
  const zone: string = WorkingHours.isKnownTimezone(timezone)
    ? timezone!
    : "UTC";
  const parsed: SimpleWorkingHours | null = WorkingHours.toSimpleHours({
    hours: value,
    timezone: zone,
  });

  if (parsed) {
    return parsed;
  }

  const hours: RestrictionTimes | null = WorkingHours.toRestrictionTimes(value);

  if (!hours || hours.restrictionType === RestrictionType.None) {
    return { ...DEFAULT_SIMPLE_WORKING_HOURS };
  }

  if (
    hours.restrictionType !== RestrictionType.Weekly ||
    WorkingHours.getSpans({ hours: hours, timezone: zone }).length > 0
  ) {
    return null;
  }

  // Hours that never open: each window ends when it starts.
  const windows: Array<{ day: number; clock: string }> = [];

  for (const window of hours.weeklyRestrictionTimes || []) {
    const start: { day: number; clock: string } | null = WorkingHours.readClock(
      window.startTime,
      zone,
    );

    if (!start) {
      return null;
    }

    windows.push(start);
  }

  if (windows.length === 0) {
    return {
      days: [],
      from: DEFAULT_SIMPLE_WORKING_HOURS.from,
      to: DEFAULT_SIMPLE_WORKING_HOURS.to,
    };
  }

  const clocks: Set<string> = new Set<string>(
    windows.map((window: { clock: string }): string => {
      return window.clock;
    }),
  );

  if (clocks.size !== 1) {
    return null;
  }

  const clock: string = windows[0]!.clock;

  return {
    days: Array.from(
      new Set<number>(
        windows.map((window: { day: number }): number => {
          return window.day;
        }),
      ),
    ).sort((a: number, b: number): number => {
      return a - b;
    }),
    from: clock,
    to: clock,
  };
};

const isSameHours: (a: SimpleWorkingHours, b: SimpleWorkingHours) => boolean = (
  a: SimpleWorkingHours,
  b: SimpleWorkingHours,
): boolean => {
  return (
    a.from === b.from &&
    a.to === b.to &&
    a.days.length === b.days.length &&
    a.days.every((day: number, index: number): boolean => {
      return b.days[index] === day;
    })
  );
};

const WorkingHoursPicker: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  const parsed: SimpleWorkingHours | null = WorkingHours.toSimpleHours({
    hours: props.value,
    timezone: props.timezone,
  });

  /*
   * Which editor the hours open in is settled when they are first shown:
   * hours that change while being edited - a day unticked, the end moved to
   * the start for a moment - stay in the picker.
   */
  const [shown] = useState<SimpleWorkingHours | null>(
    (): SimpleWorkingHours | null => {
      return readSimpleWorkingHours(props.value, props.timezone);
    },
  );
  const isSimple: boolean = shown !== null;

  const [draft, setDraft] = useState<SimpleWorkingHours>(
    shown || DEFAULT_SIMPLE_WORKING_HOURS,
  );

  // Hours changed from outside - another zone, the form reset - are shown.
  useEffect(() => {
    if (parsed && !isSameHours(parsed, draft)) {
      setDraft(parsed);
    }
  }, [parsed?.days.join(","), parsed?.from, parsed?.to]);

  if (!isSimple) {
    return (
      <RestrictionTimesFieldElement
        error={props.error}
        onChange={props.onChange}
        value={WorkingHours.toRestrictionTimes(props.value) || undefined}
        timezone={props.timezone}
        hidesNoRestrictions={true}
        timezoneNoteTemplate={WORKING_HOURS_TIMEZONE_NOTE}
        addWindowTitle={ADD_WORKING_HOURS_TITLE}
        marksWindowsToCheck={true}
        windowToCheckNoteTemplate={WORKING_HOURS_WINDOW_TO_CHECK_NOTE}
      />
    );
  }

  /*
   * The windows saved on other days than they are on, said once each: the
   * day buttons show the days they are on.
   */
  const windowToCheckNotes: Array<string> = props.timezone
    ? Array.from(
        new Set<string>(
          WorkingHours.getWindowsToCheck({
            hours: props.value,
            timezone: props.timezone,
          }).map((window: WindowToCheck): string => {
            return getWindowToCheckNote({
              translator: translator,
              window: window,
              timezone: props.timezone!,
              template: WORKING_HOURS_WINDOW_TO_CHECK_NOTE,
            });
          }),
        ),
      )
    : [];

  const from: number | null = WorkingHours.parseClock(draft.from);
  const to: number | null = WorkingHours.parseClock(draft.to);

  return (
    <HoursOnDays
      testId={WORKING_HOURS_PICKER_TEST_ID}
      value={draft}
      endsNextDay={from !== null && to !== null && to < from}
      error={props.error}
      onChange={(next: SimpleWorkingHours) => {
        setDraft(next);
        props.onChange?.(
          WorkingHours.fromSimpleHours({ ...next, timezone: props.timezone }),
        );
      }}
    >
      {windowToCheckNotes.map((note: string) => {
        return (
          <p
            key={note}
            className={WINDOW_TO_CHECK_NOTE_CLASS_NAME}
            data-testid={WORKING_HOURS_WINDOW_TO_CHECK_TEST_ID}
          >
            {note}
          </p>
        );
      })}
    </HoursOnDays>
  );
};

export default WorkingHoursPicker;
