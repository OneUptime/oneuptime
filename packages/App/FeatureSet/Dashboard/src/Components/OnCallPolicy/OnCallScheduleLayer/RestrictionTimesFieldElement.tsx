import { TIME_ZONE_NOTE_CLASS_NAME } from "./LayerDateTimeFieldElement";
import {
  RestrictionPresetKind,
  buildRestrictionPreset,
  detectRestrictionPreset,
} from "./RestrictionPresets";
import {
  WORKING_HOURS_DAY_NAMES,
  WORKING_HOURS_DAY_SHORT_NAMES,
} from "../../OnCallRule/WorkingHoursText";
import FieldError from "Common/UI/Components/Forms/Fields/FieldError";
import OneUptimeDate from "Common/Types/Date";
import DayOfWeek from "Common/Types/Day/DayOfWeek";
import IconProp from "Common/Types/Icon/IconProp";
import RestrictionTimes, {
  RestrictionType,
  WeeklyResctriction,
} from "Common/Types/OnCallDutyPolicy/RestrictionTimes";
import WeeklyWindowDays, {
  WindowToCheck,
} from "Common/Types/OnCallDutyPolicy/WeeklyWindowDays";
import WorkingHours, {
  SimpleWorkingHours,
} from "Common/Types/OnCallDutyPolicy/WorkingHours";
import { translatableTerm } from "Common/Types/Translator";
import TimezoneAlias from "Common/Types/TimezoneAlias";
import Typeof from "Common/Types/Typeof";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import Dropdown, {
  DropdownOption,
} from "Common/UI/Components/Dropdown/Dropdown";
import { writeStandAloneDayName } from "Common/Types/DateLanguage";
// removed InputType.TIME usage in favor of TimePicker
import TimePicker from "Common/UI/Components/TimePicker/Index";
import BasicRadioButtons from "Common/UI/Components/RadioButtons/BasicRadioButtons";
import { GetReactElementFunction } from "Common/UI/Types/FunctionTypes";
import DropdownUtil from "Common/UI/Utils/Dropdown";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useId,
  useState,
} from "react";

/*
 * The days of the week as a weekly window's two day menus list them: each
 * name as the reader's language writes a day in a menu (#7660) - "Lunes"
 * in Spanish, "lundi" in French, "mandag" in Danish, as CLDR has it - drawn
 * as written, so the day picked reads as it is listed.
 */
export const getDayOfWeekMenuOptions: (
  translator: Translator,
) => Array<DropdownOption> = (
  translator: Translator,
): Array<DropdownOption> => {
  return DropdownUtil.getDropdownOptionsFromEnum(DayOfWeek).map(
    (option: DropdownOption): DropdownOption => {
      return {
        ...option,
        label: writeStandAloneDayName({
          name: translator.translateText(option.label) || option.label,
          language: translator.language,
          context: "menu",
        }),
        isUserContent: true,
        isInPageDirection: true,
      };
    },
  );
};

export interface ComponentProps {
  error?: string | undefined;
  onChange?: ((value: RestrictionTimes) => void) | undefined;
  value?: RestrictionTimes | undefined;
  /*
   * The schedule's IANA timezone. Restriction wall-clock times are ENFORCED by
   * the engine in this zone, but the TimePicker captures/displays in the
   * viewer's own zone (their User Settings zone, else the browser's). Without
   * reconciling the two, an admin in a different zone silently configured the
   * wrong hours (audit F1). When set, times are entered, displayed and stored
   * as wall-clock in this zone; when omitted, the viewer's zone is used.
   */
  timezone?: string | undefined;
  /*
   * For hours that must hold a window - an on-call rule's working hours
   * (WorkingHours) - rather than a layer's limits: 24/7, the presets and
   * Custom are not offered, only times of the day or of the week.
   */
  hidesNoRestrictions?: boolean | undefined;
  /*
   * What the line under the times says of the zone they are in, with a
   * {{timezone}} placeholder: the schedule's, unless the caller says whose
   * (translationKey'd where it is written).
   */
  timezoneNoteTemplate?: string | undefined;
  // The button that adds a weekly window, when "Add Restriction Time" is not its name.
  addWindowTitle?: string | undefined;
  /*
   * Say under a weekly window whose times fall on other days than it was
   * saved with that it is on call on the days shown (getWindowToCheckNote):
   * a schedule layer's form, whose days the Layers page's Save changes stores (#11455),
   * and an on-call rule's working hours or a criteria's active hours
   * (#11522), in the words of windowToCheckNoteTemplate.
   */
  marksWindowsToCheck?: boolean | undefined;
  /*
   * What the note says, with {{startDay}}, {{endDay}} and {{timezone}}: a
   * layer's words unless given (translationKey'd where it is written).
   */
  windowToCheckNoteTemplate?: string | undefined;
  // The addWindowTitle is in the reader's words already, drawn as given (Button's isTitleTranslated).
  isAddWindowTitleTranslated?: boolean | undefined;
}

/*
 * Over each clock: the start and the end of a window, as a form names its
 * fields - quiet and in the reader's words. They were the detail cards'
 * tracked capitals with a dot after them ("FROM: •"), which shouted over a
 * time field.
 */
export const RESTRICTION_TIME_LABEL_CLASS_NAME: string =
  "mb-1 text-xs font-medium text-gray-500";

// One end of a weekly window: its day over its time, as wide as the time.
export const RESTRICTION_WINDOW_END_CLASS_NAME: string = "flex flex-col gap-2";

type CopyRestrictionTimesFunction = (
  value: RestrictionTimes,
) => RestrictionTimes;

/*
 * A copy of the restrictions that shares nothing with the value it was made
 * from, so editing it never changes the caller's object. RestrictionTimes.
 * fromJSON alone does not give that: it hands back an instance it is given,
 * and an instance built from JSON keeps the JSON's day / weekly objects.
 */
const copyRestrictionTimes: CopyRestrictionTimesFunction = (
  value: RestrictionTimes,
): RestrictionTimes => {
  const source: RestrictionTimes = RestrictionTimes.fromJSON(value);
  const copy: RestrictionTimes = new RestrictionTimes();

  copy.restrictionType = source.restrictionType;
  copy.dayRestrictionTimes = source.dayRestrictionTimes
    ? { ...source.dayRestrictionTimes }
    : null;
  copy.weeklyRestrictionTimes = (source.weeklyRestrictionTimes || []).map(
    (weeklyRestriction: WeeklyResctriction): WeeklyResctriction => {
      return { ...weeklyRestriction };
    },
  );

  return copy;
};

/*
 * The ids of the From: and To: labels over one window's controls, which
 * name them for a screen reader (#7722). Each clock is the shared
 * TimePicker, a group that otherwise falls back to "Time input", and each
 * weekly window's day picker had no name at all: with three weekly windows
 * a screen reader heard six clocks called "Time input" and nothing said
 * which began a window and which ended one. A weekly window's ids carry its
 * place, so two windows never share one.
 */
export const getRestrictionTimeLabelIds: (data: {
  baseId: string;
  // A weekly window's place in the list; left out for the daily window.
  windowIndex?: number | undefined;
}) => { from: string; to: string } = (data: {
  baseId: string;
  windowIndex?: number | undefined;
}): { from: string; to: string } => {
  const prefix: string =
    data.windowIndex === undefined
      ? `${data.baseId}-daily`
      : `${data.baseId}-window-${data.windowIndex}`;

  return { from: `${prefix}-from`, to: `${prefix}-to` };
};

/*
 * The zone a window's times are shown in: the schedule's, or for a schedule
 * without one the reader's own (the TimePicker's), the one the note under
 * the times names.
 */
export const getShownTimezone: (timezone: string | undefined) => string = (
  timezone: string | undefined,
): string => {
  return timezone || OneUptimeDate.getCurrentTimezone().toString();
};

/*
 * THE DAY A WEEKLY WINDOW'S MENU SHOWS IS THE DAY IT IS ON CALL (#11455):
 * the day its time falls on in the zone it is shown in, as the engine and
 * the layer's summary read it. It showed the day the window was saved
 * with, which a window dated on another day - written through the API, or
 * stored before its schedule's zone changed - is not on call on. A time
 * that is no date and time shows the day saved. Read by the reader the
 * engine and working hours read a window by (WeeklyWindowDays, #11522).
 */
export const getShownDay: (data: {
  time: unknown;
  savedDay: DayOfWeek;
  timezone: string;
}) => DayOfWeek = (data: {
  time: unknown;
  savedDay: DayOfWeek;
  timezone: string;
}): DayOfWeek => {
  return (
    WeeklyWindowDays.readTimeOnClock(data.time, data.timezone)?.day ||
    data.savedDay
  );
};

// A layer's note, which the Layers page's Save changes answers.
export const LAYER_WINDOW_TO_CHECK_NOTE: string = translationKey(
  "Saved as {{startDay}} to {{endDay}}, but on call on the days shown, which its times fall on in {{timezone}}. Pick the days you mean, then save the layer.",
);

/*
 * Under a window whose times fall on other days than it was saved with:
 * what it was saved as, that it is on call on the days shown, and why - in
 * the reader's words, each day as their language writes one in a sentence.
 */
export const getWindowToCheckNote: (data: {
  translator: Translator;
  window: WindowToCheck;
  timezone: string;
  // The note's words: a layer's unless given.
  template?: string | undefined;
}) => string = (data: {
  translator: Translator;
  window: WindowToCheck;
  timezone: string;
  template?: string | undefined;
}): string => {
  return data.translator.translateTemplate(
    data.template || LAYER_WINDOW_TO_CHECK_NOTE,
    {
      startDay: translatableTerm(data.window.startDay || data.window.startsOn),
      endDay: translatableTerm(data.window.endDay || data.window.endsOn),
      timezone: TimezoneAlias.getCanonicalTimezone(data.timezone),
    },
  );
};

// The line under a window to check: amber, as the page's other notices.
export const WINDOW_TO_CHECK_NOTE_CLASS_NAME: string =
  "mt-2 max-w-xl text-xs text-amber-700";

const RestrictionTimesFieldElement: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const labelBaseId: string = `restriction-times-${useId()}`;
  const [restrictionTimes, setRestrictionTimes] = useState<
    RestrictionTimes | undefined
  >(props.value ? copyRestrictionTimes(props.value) : undefined);

  useEffect(() => {
    if (props.value) {
      setRestrictionTimes(copyRestrictionTimes(props.value));
    } else {
      setRestrictionTimes(undefined);
    }
  }, [props.value]);

  // The zone the times are shown, picked and moved between days in.
  const shownTimezone: string = getShownTimezone(props.timezone);

  const [useCustomWeeklySpans, setUseCustomWeeklySpans] =
    useState<boolean>(false);

  const [simpleWeeklyDraft, setSimpleWeeklyDraft] =
    useState<SimpleWorkingHours | null>(() => {
      if (props.hidesNoRestrictions || !props.value) {
        return null;
      }
      return WorkingHours.toSimpleHours({
        hours: props.value,
        timezone: shownTimezone,
      });
    });

  useEffect(() => {
    if (props.hidesNoRestrictions) {
      return;
    }

    if (
      !restrictionTimes ||
      restrictionTimes.restrictionType !== RestrictionType.Weekly
    ) {
      setSimpleWeeklyDraft(null);
      setUseCustomWeeklySpans(false);
      return;
    }

    const parsedSimple: SimpleWorkingHours | null = WorkingHours.toSimpleHours({
      hours: restrictionTimes,
      timezone: shownTimezone,
    });

    if (parsedSimple) {
      setSimpleWeeklyDraft(parsedSimple);
    } else if ((restrictionTimes.weeklyRestrictionTimes || []).length > 0) {
      setSimpleWeeklyDraft(null);
    }
  }, [restrictionTimes, shownTimezone, props.hidesNoRestrictions]);

  /*
   * The windows whose times fall on other days than they were saved with,
   * by their place: each says so under it (getWindowToCheckNote).
   */
  const windowsToCheck: Map<number, WindowToCheck> = new Map<
    number,
    WindowToCheck
  >(
    props.marksWindowsToCheck
      ? WeeklyWindowDays.getWindowsToCheck(
          restrictionTimes,
          props.timezone || null,
        ).map((window: WindowToCheck): [number, WindowToCheck] => {
          return [window.index, window];
        })
      : [],
  );

  const activePreset: RestrictionPresetKind | null = !props.hidesNoRestrictions
    ? detectRestrictionPreset(restrictionTimes, shownTimezone)
    : null;

  /*
   * Custom, picked on a layer's hours: its times of the day or of the week
   * open even while they still match a preset, to be changed from there.
   */
  const [isCustomChosen, setIsCustomChosen] = useState<boolean>(false);

  /*
   * A layer's hours are one choice (#13777): 24/7, a preset, or Custom,
   * which opens the times of the day or of the week. They were preset
   * buttons over radios that set the same thing - "24/7" over "No
   * Restrictions", "Business hours" over "Specific Times of the Week" - so
   * a click on one changed what the other showed. Hours no preset matches
   * are Custom, and so are hours with a window to check, whose notes are
   * under its times.
   */
  const isCustomSelected: boolean =
    !props.hidesNoRestrictions &&
    activePreset !== RestrictionPresetKind.Always &&
    (isCustomChosen || activePreset === null || windowsToCheck.size > 0);

  const isSimpleWeeklyActive: boolean =
    !props.hidesNoRestrictions &&
    !useCustomWeeklySpans &&
    windowsToCheck.size === 0 &&
    simpleWeeklyDraft !== null;

  /*
   * Every edit starts from a copy of the current restrictions, so neither this
   * component's state nor the value the form holds is changed in place.
   */
  const getEditableRestrictionTimes: () => RestrictionTimes =
    (): RestrictionTimes => {
      return restrictionTimes
        ? copyRestrictionTimes(restrictionTimes)
        : new RestrictionTimes();
    };

  /*
   * Display a stored instant in the TimePicker as its wall-clock IN THE SCHEDULE
   * TIMEZONE. The picker reads hours and minutes in the current timezone
   * (OneUptimeDate.getLocalHours), so we hand it a Date whose current-timezone
   * wall clock is the schedule-zone wall-clock. That is why this uses the
   * current-timezone helpers, not the browser-local ones the schedule preview
   * grid needs. Inverse of timePickerValueToStoredDate.
   */
  const storedDateToTimePickerValue: (
    stored: Date | undefined,
  ) => string | undefined = (stored: Date | undefined): string | undefined => {
    if (!stored) {
      return OneUptimeDate.toString(stored as any);
    }
    const display: Date = props.timezone
      ? OneUptimeDate.getLocalDateFromWallClockInTimezone(
          stored,
          props.timezone,
        )
      : stored;
    return OneUptimeDate.toString(display);
  };

  /*
   * Convert a TimePicker onChange value (a wall clock in the current timezone,
   * see OneUptimeDate.getDateWithCustomTime) into the instant to STORE,
   * reinterpreting the entered wall-clock in the schedule timezone so it is
   * enforced exactly as typed (audit F1).
   */
  const timePickerValueToStoredDate: (value: any) => Date = (
    value: any,
  ): Date => {
    let date: Date = OneUptimeDate.getCurrentDate();

    if (value instanceof Date) {
      date = value;
    }

    if (typeof value === Typeof.String) {
      date = OneUptimeDate.fromString(value);
    }

    return props.timezone
      ? OneUptimeDate.getInstantFromLocalWallClockInTimezone(
          date,
          props.timezone,
        )
      : date;
  };

  const getDailyRestriction: GetReactElementFunction = (): ReactElement => {
    // show start time to end time input fields

    const labelIds: { from: string; to: string } = getRestrictionTimeLabelIds({
      baseId: labelBaseId,
    });

    return (
      <div className="flex flex-wrap gap-x-5 gap-y-3">
        <div>
          <p id={labelIds.from} className={RESTRICTION_TIME_LABEL_CLASS_NAME}>
            {translator.translateText("From:")}
          </p>
          <TimePicker
            ariaLabelledby={labelIds.from}
            value={storedDateToTimePickerValue(
              restrictionTimes?.dayRestrictionTimes?.startTime,
            )}
            onChange={(value: any) => {
              const date: Date = timePickerValueToStoredDate(value);

              const tempRestrictionTimes: RestrictionTimes =
                getEditableRestrictionTimes();

              if (!tempRestrictionTimes.dayRestrictionTimes) {
                tempRestrictionTimes.dayRestrictionTimes = {
                  startTime: date,
                  endTime: date,
                };
              }

              tempRestrictionTimes.dayRestrictionTimes.startTime = date;

              updateRestrictionTimes(tempRestrictionTimes);
            }}
          />
        </div>
        <div>
          <p id={labelIds.to} className={RESTRICTION_TIME_LABEL_CLASS_NAME}>
            {translator.translateText("To:")}
          </p>
          <TimePicker
            ariaLabelledby={labelIds.to}
            value={storedDateToTimePickerValue(
              restrictionTimes?.dayRestrictionTimes?.endTime,
            )}
            onChange={(value: any) => {
              const date: Date = timePickerValueToStoredDate(value);

              const tempRestrictionTimes: RestrictionTimes =
                getEditableRestrictionTimes();

              if (!tempRestrictionTimes.dayRestrictionTimes) {
                tempRestrictionTimes.dayRestrictionTimes = {
                  startTime: date,
                  endTime: date,
                };
              }

              tempRestrictionTimes.dayRestrictionTimes.endTime = date;

              updateRestrictionTimes(tempRestrictionTimes);
            }}
          />
        </div>
      </div>
    );
  };

  /*
   * Build a default weekly restriction whose timestamps are anchored to the
   * named weekday IN THE SCHEDULE TIMEZONE. The engine enforces the weekday from
   * getDayOfWeek(startTime, tz); the Common default alone lands the timestamp on
   * the right weekday only in the server/browser zone, so near the midnight
   * boundary a differing schedule zone would still enforce the wrong day. We
   * interpret the default 00:00 / 01:00 as schedule-tz wall-clock (mirroring the
   * TimePicker onChange handlers) and move to the target weekday, so the enforced
   * day/time exactly match the dropdown (audit M4). A no-op beyond the Common
   * default when no schedule timezone is set.
   */
  const buildDefaultWeeklyRestriction: () => WeeklyResctriction =
    (): WeeklyResctriction => {
      const startDay: DayOfWeek = DayOfWeek.Sunday;
      const endDay: DayOfWeek = DayOfWeek.Monday;
      const now: Date = OneUptimeDate.getCurrentDate();

      const startTime: Date = OneUptimeDate.moveDateToTheDayOfWeek(
        timePickerValueToStoredDate(
          OneUptimeDate.getDateWithCustomTime({
            hours: 0,
            minutes: 0,
            seconds: 0,
          }),
        ),
        now,
        startDay,
        shownTimezone,
      );

      const endTime: Date = OneUptimeDate.moveDateToTheDayOfWeek(
        timePickerValueToStoredDate(
          OneUptimeDate.getDateWithCustomTime({
            hours: 1,
            minutes: 0,
            seconds: 0,
          }),
        ),
        now,
        endDay,
        shownTimezone,
      );

      return { startDay, endDay, startTime, endTime };
    };

  const clockStringToTimePickerValue: (clock: string) => string = (
    clock: string,
  ): string => {
    const minutes: number = WorkingHours.parseClock(clock) ?? 9 * 60;
    return OneUptimeDate.toString(
      OneUptimeDate.getDateWithCustomTime({
        hours: Math.floor(minutes / 60),
        minutes: minutes % 60,
        seconds: 0,
      }),
    );
  };

  const applySimpleWeeklyChange: (next: SimpleWorkingHours) => void = (
    next: SimpleWorkingHours,
  ): void => {
    setSimpleWeeklyDraft(next);
    updateRestrictionTimes(
      WorkingHours.fromSimpleHours({
        days: next.days,
        from: next.from,
        to: next.to,
        timezone: shownTimezone,
      }),
    );
  };

  const getSimpleWeeklySelector: () => ReactElement = (): ReactElement => {
    const draft: SimpleWorkingHours = simpleWeeklyDraft || {
      days: [0, 1, 2, 3, 4],
      from: "09:00",
      to: "17:00",
    };

    const labelIds: { from: string; to: string } = getRestrictionTimeLabelIds({
      baseId: labelBaseId,
      windowIndex: 0,
    });

    const fromMinutes: number | null = WorkingHours.parseClock(draft.from);
    const toMinutes: number | null = WorkingHours.parseClock(draft.to);
    const endsNextDay: boolean =
      fromMinutes !== null && toMinutes !== null && toMinutes < fromMinutes;

    return (
      <div className="ml-8 space-y-4" data-testid="weekly-day-multiselect">
        <div>
          <p className={RESTRICTION_TIME_LABEL_CLASS_NAME}>
            {translator.translateText("Days")}
          </p>
          <div className="flex flex-wrap gap-1.5">
            {WORKING_HOURS_DAY_SHORT_NAMES.map(
              (shortNameKey: string, dayIndex: number): ReactElement => {
                const isSelected: boolean = draft.days.includes(dayIndex);
                const fullDayName: string = writeStandAloneDayName({
                  name:
                    translator.translateText(
                      WORKING_HOURS_DAY_NAMES[dayIndex]!,
                    ) || WORKING_HOURS_DAY_NAMES[dayIndex]!,
                  language: translator.language,
                  context: "standAlone",
                });
                const shortLabel: string = writeStandAloneDayName({
                  name: translator.translateText(shortNameKey) || shortNameKey,
                  language: translator.language,
                  context: "standAlone",
                });

                return (
                  <button
                    key={dayIndex}
                    type="button"
                    aria-label={fullDayName}
                    aria-pressed={isSelected}
                    data-testid={`weekly-day-toggle-${dayIndex}`}
                    onClick={() => {
                      const nextDays: Array<number> = isSelected
                        ? draft.days.filter((d: number): boolean => {
                            return d !== dayIndex;
                          })
                        : [...draft.days, dayIndex].sort(
                            (a: number, b: number): number => {
                              return a - b;
                            },
                          );

                      applySimpleWeeklyChange({ ...draft, days: nextDays });
                    }}
                    className={`min-w-[2.75rem] rounded-md border px-2.5 py-1.5 text-xs font-medium transition-colors focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 ${
                      isSelected
                        ? "border-indigo-500 bg-indigo-50 text-indigo-700"
                        : "border-gray-200 bg-white text-gray-700 hover:bg-gray-50"
                    }`}
                  >
                    {shortLabel}
                  </button>
                );
              },
            )}
          </div>
          {draft.days.length === 0 && (
            <p className="mt-1.5 text-xs text-amber-700">
              {translator.translateText("Select at least one day of the week.")}
            </p>
          )}
        </div>

        <div className="flex flex-wrap gap-x-5 gap-y-3">
          <div>
            <p id={labelIds.from} className={RESTRICTION_TIME_LABEL_CLASS_NAME}>
              {translator.translateText("From:")}
            </p>
            <TimePicker
              ariaLabelledby={labelIds.from}
              value={clockStringToTimePickerValue(draft.from)}
              onChange={(value: any) => {
                const stored: Date = timePickerValueToStoredDate(value);
                const clock: string | undefined = WorkingHours.readClock(
                  stored,
                  shownTimezone,
                )?.clock;

                if (clock) {
                  applySimpleWeeklyChange({ ...draft, from: clock });
                }
              }}
            />
          </div>
          <div>
            <p id={labelIds.to} className={RESTRICTION_TIME_LABEL_CLASS_NAME}>
              {translator.translateText("To:")}
            </p>
            <TimePicker
              ariaLabelledby={labelIds.to}
              value={clockStringToTimePickerValue(draft.to)}
              onChange={(value: any) => {
                const stored: Date = timePickerValueToStoredDate(value);
                const clock: string | undefined = WorkingHours.readClock(
                  stored,
                  shownTimezone,
                )?.clock;

                if (clock) {
                  applySimpleWeeklyChange({ ...draft, to: clock });
                }
              }}
            />
            {endsNextDay && (
              <p className="mt-1 text-xs text-gray-500">
                {translator.translateText("Ends the next day")}
              </p>
            )}
          </div>
        </div>

        <div>
          <Button
            title="Use custom day-to-day spans"
            buttonStyle={ButtonStyleType.LINK}
            buttonSize={ButtonSize.ExtraSmall}
            dataTestId="weekly-switch-to-custom-spans"
            onClick={() => {
              setUseCustomWeeklySpans(true);
            }}
          />
        </div>
      </div>
    );
  };

  const getWeeklyTimeRestrictions: GetReactElementFunction =
    (): ReactElement => {
      if (isSimpleWeeklyActive) {
        return getSimpleWeeklySelector();
      }

      return (
        <div>
          {/* A window apart from the next, so each From reads with its To. */}
          <div className="ml-8 space-y-4">
            {/** LIST */}

            {restrictionTimes?.weeklyRestrictionTimes?.map(
              (weeklyRestriction: WeeklyResctriction, i: number) => {
                return (
                  <div key={i} className="flex">
                    <div>
                      {getWeeklyTimeRestriction({
                        weeklyRestriction,
                        windowIndex: i,
                        onChange: (value: WeeklyResctriction) => {
                          const tempRestrictionTimes: RestrictionTimes =
                            getEditableRestrictionTimes();

                          if (!tempRestrictionTimes.weeklyRestrictionTimes) {
                            tempRestrictionTimes.weeklyRestrictionTimes = [];
                          }

                          tempRestrictionTimes.weeklyRestrictionTimes[i] =
                            value;

                          updateRestrictionTimes(tempRestrictionTimes);
                        },
                        onDelete: () => {
                          const tempRestrictionTimes: RestrictionTimes =
                            getEditableRestrictionTimes();

                          if (!tempRestrictionTimes.weeklyRestrictionTimes) {
                            tempRestrictionTimes.weeklyRestrictionTimes = [];
                          }

                          tempRestrictionTimes.weeklyRestrictionTimes.splice(
                            i,
                            1,
                          );

                          updateRestrictionTimes(tempRestrictionTimes);
                        },
                      })}
                    </div>
                  </div>
                );
              },
            )}
          </div>

          {/* Level with the windows above it. */}
          <div className="ml-8 mt-3 flex flex-wrap items-center gap-3">
            {/** show add button */}
            <Button
              title={props.addWindowTitle || "Add Restriction Time"}
              isTitleTranslated={
                Boolean(props.addWindowTitle) &&
                props.isAddWindowTitleTranslated
              }
              buttonStyle={ButtonStyleType.NORMAL}
              icon={IconProp.Add}
              onClick={() => {
                const tempRestrictionTimes: RestrictionTimes =
                  getEditableRestrictionTimes();

                if (!tempRestrictionTimes.weeklyRestrictionTimes) {
                  tempRestrictionTimes.weeklyRestrictionTimes = [];
                }

                tempRestrictionTimes.weeklyRestrictionTimes.push(
                  buildDefaultWeeklyRestriction(),
                );

                updateRestrictionTimes(tempRestrictionTimes);
              }}
            />
            {!props.hidesNoRestrictions && (
              <Button
                title="Use same hours on selected days"
                buttonStyle={ButtonStyleType.LINK}
                buttonSize={ButtonSize.ExtraSmall}
                dataTestId="weekly-switch-to-simple"
                onClick={() => {
                  setUseCustomWeeklySpans(false);
                  const existingSimple: SimpleWorkingHours | null =
                    WorkingHours.toSimpleHours({
                      hours: restrictionTimes,
                      timezone: shownTimezone,
                    });

                  if (existingSimple && windowsToCheck.size === 0) {
                    setSimpleWeeklyDraft(existingSimple);
                  } else {
                    applySimpleWeeklyChange({
                      days: [0, 1, 2, 3, 4],
                      from: "09:00",
                      to: "17:00",
                    });
                  }
                }}
              />
            )}
          </div>
        </div>
      );
    };

  type GetWeeklyRestrictionFunction = (params: {
    weeklyRestriction: WeeklyResctriction;
    // Its place in the list, for the ids of its labels.
    windowIndex: number;
    onChange: (value: WeeklyResctriction) => void;
    onDelete: () => void;
  }) => ReactElement;

  const getWeeklyTimeRestriction: GetWeeklyRestrictionFunction = (params: {
    weeklyRestriction: WeeklyResctriction;
    windowIndex: number;
    onChange: (value: WeeklyResctriction) => void;
    onDelete: () => void;
  }): ReactElement => {
    // show start time to end time input fields

    // Each end's label names its day picker and its clock.
    const labelIds: { from: string; to: string } = getRestrictionTimeLabelIds({
      baseId: labelBaseId,
      windowIndex: params.windowIndex,
    });

    const dayOptions: Array<DropdownOption> =
      getDayOfWeekMenuOptions(translator);

    // The menu's own option for a day, so the day picked reads as listed.
    const dayOption: (day: DayOfWeek) => DropdownOption | undefined = (
      day: DayOfWeek,
    ): DropdownOption | undefined => {
      return dayOptions.find((option: DropdownOption): boolean => {
        return option.value === day;
      });
    };

    // The days it is on call from and to, which its menus show (getShownDay).
    const startDayShown: DayOfWeek = getShownDay({
      time: params.weeklyRestriction.startTime,
      savedDay: params.weeklyRestriction.startDay,
      timezone: shownTimezone,
    });
    const endDayShown: DayOfWeek = getShownDay({
      time: params.weeklyRestriction.endTime,
      savedDay: params.weeklyRestriction.endDay,
      timezone: shownTimezone,
    });

    const toCheck: WindowToCheck | undefined = windowsToCheck.get(
      params.windowIndex,
    );

    /*
     * One window, one row: From and To side by side, each its day over its
     * time, and Delete level with the times. The day picker is as wide as
     * the time under it: it was as wide as its day's name, so its arrow and
     * its clear button wrapped under the day. On a narrow screen To and
     * Delete wrap under From rather than running past the card's edge.
     */
    // The window's row, and under it what it says when it is to be checked.
    return (
      <React.Fragment>
        <div className="mt-2 flex flex-wrap items-end gap-x-5 gap-y-3">
          <div>
            <p id={labelIds.from} className={RESTRICTION_TIME_LABEL_CLASS_NAME}>
              {translator.translateText("From:")}
            </p>
            <div className={RESTRICTION_WINDOW_END_CLASS_NAME}>
              <div>
                <Dropdown
                  ariaLabelledby={labelIds.from}
                  isClearable={false}
                  options={dayOptions}
                  value={dayOption(startDayShown)}
                  onChange={(value: any) => {
                    const weeklyRestriction: WeeklyResctriction = {
                      ...params.weeklyRestriction,
                      startDay: value,
                    };

                    // move start time to the new start day (in the zone shown)
                    if (weeklyRestriction.startTime) {
                      weeklyRestriction.startTime =
                        OneUptimeDate.moveDateToTheDayOfWeek(
                          weeklyRestriction.startTime,
                          OneUptimeDate.getCurrentDate(),
                          value,
                          shownTimezone,
                        );
                    }
                    params.onChange(weeklyRestriction);
                  }}
                />
              </div>
              <div>
                <TimePicker
                  ariaLabelledby={labelIds.from}
                  value={storedDateToTimePickerValue(
                    params.weeklyRestriction?.startTime,
                  )}
                  onChange={(value: any) => {
                    const date: Date = timePickerValueToStoredDate(value);

                    /*
                     * Keep the day it shows: move the new time onto it, in the
                     * zone it is shown in, so the weekday matches the engine's.
                     */
                    params.onChange({
                      ...params.weeklyRestriction,
                      startDay: startDayShown,
                      startTime: OneUptimeDate.moveDateToTheDayOfWeek(
                        date,
                        OneUptimeDate.getCurrentDate(),
                        startDayShown,
                        shownTimezone,
                      ),
                    });
                  }}
                />
              </div>
            </div>
          </div>
          <div>
            <p id={labelIds.to} className={RESTRICTION_TIME_LABEL_CLASS_NAME}>
              {translator.translateText("To:")}
            </p>
            <div className={RESTRICTION_WINDOW_END_CLASS_NAME}>
              <div>
                <Dropdown
                  ariaLabelledby={labelIds.to}
                  isClearable={false}
                  options={dayOptions}
                  value={dayOption(endDayShown)}
                  onChange={(value: any) => {
                    const weeklyRestriction: WeeklyResctriction = {
                      ...params.weeklyRestriction,
                      endDay: value,
                    };

                    // move end time to the new end day (in the zone shown)
                    if (weeklyRestriction.endTime) {
                      weeklyRestriction.endTime =
                        OneUptimeDate.moveDateToTheDayOfWeek(
                          weeklyRestriction.endTime,
                          OneUptimeDate.getCurrentDate(),
                          value,
                          shownTimezone,
                        );
                    }
                    params.onChange(weeklyRestriction);
                  }}
                />
              </div>
              <div>
                <TimePicker
                  ariaLabelledby={labelIds.to}
                  value={storedDateToTimePickerValue(
                    params.weeklyRestriction?.endTime,
                  )}
                  onChange={(value: any) => {
                    const date: Date = timePickerValueToStoredDate(value);

                    // Keep the day it shows, as the start's time does.
                    params.onChange({
                      ...params.weeklyRestriction,
                      endDay: endDayShown,
                      endTime: OneUptimeDate.moveDateToTheDayOfWeek(
                        date,
                        OneUptimeDate.getCurrentDate(),
                        endDayShown,
                        shownTimezone,
                      ),
                    });
                  }}
                />
              </div>
            </div>
          </div>

          {/* The row's gap spaces it. */}
          <div>
            <Button
              title="Delete"
              buttonStyle={ButtonStyleType.NORMAL}
              icon={IconProp.Trash}
              onClick={() => {
                params.onDelete();
              }}
            />
          </div>
        </div>
        {toCheck && (
          <p
            className={WINDOW_TO_CHECK_NOTE_CLASS_NAME}
            data-testid="restriction-window-to-check"
          >
            {getWindowToCheckNote({
              translator: translator,
              window: toCheck,
              timezone: shownTimezone,
              template: props.windowToCheckNoteTemplate,
            })}
          </p>
        )}
      </React.Fragment>
    );
  };

  type UpdateRestrictionTimesFunction = (
    restrictionTimes: RestrictionTimes,
  ) => void;

  const emitRestrictionTimes: UpdateRestrictionTimesFunction = (
    restrictionTimes: RestrictionTimes,
  ): void => {
    setRestrictionTimes(RestrictionTimes.fromJSON(restrictionTimes.toJSON()));
    if (props.onChange) {
      props.onChange(restrictionTimes);
    }
  };

  /*
   * A change made in the times of the day or of the week: they stay open,
   * Custom, even when the change lands on a preset's hours - the editor
   * does not close under the reader's hand.
   */
  const updateRestrictionTimes: UpdateRestrictionTimesFunction = (
    restrictionTimes: RestrictionTimes,
  ): void => {
    setIsCustomChosen(true);
    emitRestrictionTimes(restrictionTimes);
  };

  const presetButtons: Array<{
    kind: RestrictionPresetKind;
    label: string;
    testId: string;
  }> = [
    {
      kind: RestrictionPresetKind.Always,
      label: translationKey("24/7"),
      testId: "restriction-preset-always",
    },
    {
      kind: RestrictionPresetKind.BusinessHours,
      label: translationKey("Business hours (Mon–Fri, 9:00–17:00)"),
      testId: "restriction-preset-business-hours",
    },
    {
      kind: RestrictionPresetKind.WeeknightsAndWeekends,
      label: translationKey("Weeknights & weekends"),
      testId: "restriction-preset-weeknights-weekends",
    },
    {
      kind: RestrictionPresetKind.WeekdaysOnly,
      label: translationKey("Weekdays only"),
      testId: "restriction-preset-weekdays-only",
    },
  ];

  // A layer's hours set to Mon–Fri, 9:00–17:00, as the times of the week.
  const pickBusinessHours: () => void = (): void => {
    setUseCustomWeeklySpans(false);
    setSimpleWeeklyDraft({
      days: [0, 1, 2, 3, 4],
      from: "09:00",
      to: "17:00",
    });
    emitRestrictionTimes(
      buildRestrictionPreset(
        RestrictionPresetKind.BusinessHours,
        shownTimezone,
      ),
    );
  };

  // The look of a choice, as the Cadence above it draws its own.
  const getChoiceClassName: (isSelected: boolean) => string = (
    isSelected: boolean,
  ): string => {
    return `rounded-md border px-3 py-1.5 text-sm font-medium transition-colors focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 ${
      isSelected
        ? "border-indigo-500 bg-indigo-50 text-indigo-700"
        : "border-gray-200 bg-white text-gray-700 hover:bg-gray-50"
    }`;
  };

  const isEditorShown: boolean =
    Boolean(props.hidesNoRestrictions) || isCustomSelected;

  return (
    <div>
      {!props.hidesNoRestrictions && (
        <div
          className="flex flex-wrap gap-1.5"
          role="group"
          aria-label={translator.translateText("Active hours")}
          data-testid="restriction-presets"
        >
          {presetButtons.map(
            (preset: {
              kind: RestrictionPresetKind;
              label: string;
              testId: string;
            }): ReactElement => {
              const isSelected: boolean =
                !isCustomSelected && activePreset === preset.kind;

              return (
                <button
                  key={preset.kind}
                  type="button"
                  aria-pressed={isSelected}
                  data-testid={preset.testId}
                  onClick={() => {
                    setIsCustomChosen(false);

                    if (preset.kind === RestrictionPresetKind.BusinessHours) {
                      pickBusinessHours();
                      return;
                    }

                    if (
                      preset.kind ===
                        RestrictionPresetKind.WeeknightsAndWeekends ||
                      preset.kind === RestrictionPresetKind.WeekdaysOnly
                    ) {
                      setUseCustomWeeklySpans(true);
                      setSimpleWeeklyDraft(null);
                    } else {
                      setUseCustomWeeklySpans(false);
                      setSimpleWeeklyDraft(null);
                    }
                    emitRestrictionTimes(
                      buildRestrictionPreset(preset.kind, shownTimezone),
                    );
                  }}
                  className={getChoiceClassName(isSelected)}
                >
                  {translator.translateText(preset.label)}
                </button>
              );
            },
          )}
          <button
            type="button"
            aria-pressed={isCustomSelected}
            data-testid="restriction-preset-custom"
            onClick={() => {
              setIsCustomChosen(true);

              /*
               * From around the clock, Custom starts from business hours,
               * to change from there; from a preset, its own hours.
               */
              if (activePreset === RestrictionPresetKind.Always) {
                pickBusinessHours();
              }
            }}
            className={getChoiceClassName(isCustomSelected)}
          >
            {translator.translateText("Custom")}
          </button>
        </div>
      )}

      {isEditorShown && (
        <div
          className={props.hidesNoRestrictions ? undefined : "mt-4"}
          data-testid="restriction-custom-hours"
        >
          <BasicRadioButtons
            onChange={(value: string) => {
              /*
               * BasicRadioButtons also reports its initialValue through onChange,
               * on mount and whenever it changes - e.g. when the form's saved
               * value arrives. That is the type already selected, not the user
               * picking an option, so it must not reset the restrictions to the
               * defaults below. It did, which replaced a layer's saved hours with
               * 00:00-01:00 every time its edit form was opened and saved.
               */
              if (value === (restrictionTimes?.restrictionType ?? "")) {
                return;
              }

              const tempRestrictionTimes: RestrictionTimes =
                getEditableRestrictionTimes();

              if (value === RestrictionType.Daily) {
                // remove all restrictions
                tempRestrictionTimes.removeAllRestrictions();
                // add daily restriction
                tempRestrictionTimes.addDefaultDailyRestriction();
                setUseCustomWeeklySpans(false);
                setSimpleWeeklyDraft(null);
                updateRestrictionTimes(tempRestrictionTimes);
              } else if (value === RestrictionType.Weekly) {
                if (!props.hidesNoRestrictions) {
                  setIsCustomChosen(true);
                  pickBusinessHours();
                } else {
                  // remove all restrictions
                  tempRestrictionTimes.removeAllRestrictions();
                  tempRestrictionTimes.restrictionType = RestrictionType.Weekly;
                  tempRestrictionTimes.dayRestrictionTimes = null;
                  tempRestrictionTimes.weeklyRestrictionTimes = [
                    buildDefaultWeeklyRestriction(),
                  ];
                  updateRestrictionTimes(tempRestrictionTimes);
                }
              }
            }}
            initialValue={restrictionTimes?.restrictionType}
            /*
             * In the reader's language: the radio draws its titles as given,
             * so they were English in every language. Around the clock is
             * the 24/7 choice above them (#13777), so no radio says it.
             */
            options={[
              {
                title:
                  translator.translateText("Specific Times of the Day") ||
                  "Specific Times of the Day",
                value: RestrictionType.Daily,
                children: getDailyRestriction(),
              },
              {
                title:
                  translator.translateText("Specific Times of the Week") ||
                  "Specific Times of the Week",
                value: RestrictionType.Weekly,
                children: getWeeklyTimeRestrictions(),
              },
            ]}
          />
        </div>
      )}

      {restrictionTimes &&
        restrictionTimes.restrictionType !== RestrictionType.None && (
          /*
           * The zone by its current name, as the rotation start and hand-off
           * over it name it ("US/Pacific" reads America/Los_Angeles), so the
           * form names one zone one way.
           */
          <p className={TIME_ZONE_NOTE_CLASS_NAME}>
            {props.timezone
              ? translator.translateTemplate(
                  props.timezoneNoteTemplate ||
                    "These times are in the schedule's timezone: {{timezone}}.",
                  {
                    timezone: TimezoneAlias.getCanonicalTimezone(
                      props.timezone,
                    ),
                  },
                )
              : translator.translateTemplate(
                  "These times are in your local timezone: {{timezone}}.",
                  { timezone: OneUptimeDate.getCurrentTimezoneString() },
                )}
          </p>
        )}

      {props.error && <FieldError message={props.error} announce="none" />}
    </div>
  );
};

export default RestrictionTimesFieldElement;
