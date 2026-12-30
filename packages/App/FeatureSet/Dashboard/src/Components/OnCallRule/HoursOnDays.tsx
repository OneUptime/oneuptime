import FieldError from "Common/UI/Components/Forms/Fields/FieldError";
import WorkingHours, {
  SimpleWorkingHours,
} from "Common/Types/OnCallDutyPolicy/WorkingHours";
import Input, { InputType } from "Common/UI/Components/Input/Input";
import { writeStandAloneDayName } from "Common/Types/DateLanguage";
import {
  WORKING_HOURS_DAY_NAMES,
  WORKING_HOURS_DAY_SHORT_NAMES,
  WORKING_HOURS_EVERY_DAY,
} from "Common/UI/Utils/HoursText";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  ReactNode,
  useId,
} from "react";

/*
 * THE SAME HOURS ON SOME DAYS OF THE WEEK: THE DAYS, AND FROM WHEN UNTIL
 * WHEN.
 *
 * A row of day buttons - "Weekdays" and "Every day" pick the usual sets at
 * once - and a start and an end time. Hours that end the next day say so
 * under the end. An on-call rule's working hours and a criteria's active
 * hours are one of these (WorkingHoursPicker), service hours are one or more
 * (ServiceHoursPicker).
 */

export const HOURS_DAYS_LABEL: string = translationKey("Days");
export const HOURS_WEEKDAYS_SHORTCUT: string = translationKey("Weekdays");
/*
 * "Start Time" and "End Time" rather than "From" and "To": every language
 * the Dashboard speaks already says these two as times of day.
 */
export const HOURS_START_LABEL: string = translationKey("Start Time");
export const HOURS_END_LABEL: string = translationKey("End Time");
export const HOURS_ENDS_NEXT_DAY: string = translationKey("Ends the next day");

export const HOURS_WEEKDAYS: ReadonlyArray<number> = [0, 1, 2, 3, 4];
export const HOURS_EVERY_DAY: ReadonlyArray<number> = [0, 1, 2, 3, 4, 5, 6];

export interface ComponentProps {
  value: SimpleWorkingHours;
  onChange: (value: SimpleWorkingHours) => void;
  // Whether they end on the day after the one they begin on.
  endsNextDay: boolean;
  // Goes under what it is about: the days when none is picked, or the times.
  error?: string | undefined;
  // What its parts are found by: `${testId}-day-0`, `${testId}-from`.
  testId: string;
  // Beside the times: the button that removes these hours, among others.
  action?: ReactElement | undefined;
  // What else is said of these hours, under them.
  children?: ReactNode;
}

const HoursOnDays: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const id: string = useId();
  const hours: SimpleWorkingHours = props.value;

  const change: (patch: Partial<SimpleWorkingHours>) => void = (
    patch: Partial<SimpleWorkingHours>,
  ): void => {
    props.onChange({ ...hours, ...patch });
  };

  const toggleDay: (day: number) => void = (day: number): void => {
    change({
      days: hours.days.includes(day)
        ? hours.days.filter((picked: number): boolean => {
            return picked !== day;
          })
        : [...hours.days, day].sort((a: number, b: number): number => {
            return a - b;
          }),
    });
  };

  const isDaysProblem: boolean = hours.days.length === 0;
  const errorLine: ReactElement = (
    <FieldError
      message={props.error || ""}
      className="mt-1.5 text-sm"
      announce="none"
    />
  );

  const timeField: (data: {
    which: "from" | "to";
    label: string;
    note?: string | undefined;
  }) => ReactElement = (data: {
    which: "from" | "to";
    label: string;
    note?: string | undefined;
  }): ReactElement => {
    const inputId: string = `${id}-${data.which}`;

    return (
      <div className="min-w-0">
        <label
          htmlFor={inputId}
          className="mb-1 block text-xs font-medium text-gray-700"
        >
          {translator.translateText(data.label)}
        </label>
        <Input
          id={inputId}
          type={InputType.TIME}
          value={hours[data.which]}
          dataTestId={`${props.testId}-${data.which}`}
          onChange={(value: string) => {
            if (WorkingHours.parseClock(value) === null) {
              return;
            }

            change({ [data.which]: value.trim().slice(0, 5) });
          }}
        />
        {data.note ? (
          <p
            className="mt-1 text-xs text-gray-500"
            data-testid={`${props.testId}-next-day`}
          >
            {translator.translateText(data.note)}
          </p>
        ) : (
          <></>
        )}
      </div>
    );
  };

  const times: ReactElement = (
    <div className="grid min-w-0 flex-1 grid-cols-2 gap-3">
      {timeField({ which: "from", label: HOURS_START_LABEL })}
      {timeField({
        which: "to",
        label: HOURS_END_LABEL,
        note: props.endsNextDay ? HOURS_ENDS_NEXT_DAY : undefined,
      })}
    </div>
  );

  return (
    <div className="max-w-lg space-y-4" data-testid={props.testId}>
      <div role="group" aria-labelledby={`${id}-days`}>
        <div className="mb-1.5 flex flex-wrap items-baseline justify-between gap-x-3 gap-y-1">
          <span
            id={`${id}-days`}
            className="block text-xs font-medium text-gray-700"
          >
            {translator.translateText(HOURS_DAYS_LABEL)}
          </span>
          <span className="flex flex-wrap gap-x-3 text-xs">
            <button
              type="button"
              className="font-medium text-indigo-600 hover:text-indigo-500"
              data-testid={`${props.testId}-weekdays`}
              onClick={() => {
                change({ days: [...HOURS_WEEKDAYS] });
              }}
            >
              {translator.translateText(HOURS_WEEKDAYS_SHORTCUT)}
            </button>
            <button
              type="button"
              className="font-medium text-indigo-600 hover:text-indigo-500"
              data-testid={`${props.testId}-every-day`}
              onClick={() => {
                change({ days: [...HOURS_EVERY_DAY] });
              }}
            >
              {translator.translateText(WORKING_HOURS_EVERY_DAY)}
            </button>
          </span>
        </div>
        <div className="grid grid-cols-7 gap-1">
          {HOURS_EVERY_DAY.map((day: number) => {
            const isPicked: boolean = hours.days.includes(day);
            /*
             * A day's name on a button stands alone: "Lunes" in Spanish,
             * "mandag" in Danish, as CLDR has each language write it
             * (#7660) - the button, its aria-label and its title alike.
             */
            const dayName: string = writeStandAloneDayName({
              name: translator.translateText(WORKING_HOURS_DAY_NAMES[day]!)!,
              language: translator.language,
              context: "standAlone",
            });
            const shortDayName: string = writeStandAloneDayName({
              name: translator.translateText(
                WORKING_HOURS_DAY_SHORT_NAMES[day]!,
              )!,
              language: translator.language,
              context: "standAlone",
            });

            return (
              <button
                key={day}
                type="button"
                aria-pressed={isPicked}
                // The whole name, so a screen reader says "Monday", not "Mon".
                aria-label={dayName}
                title={dayName}
                data-testid={`${props.testId}-day-${day}`}
                className={`min-w-0 truncate rounded-md border px-0.5 py-1.5 text-xs font-medium transition-colors ${
                  isPicked
                    ? "border-indigo-600 bg-indigo-600 text-white hover:bg-indigo-700"
                    : "border-gray-300 bg-white text-gray-700 hover:bg-gray-50"
                }`}
                onClick={() => {
                  toggleDay(day);
                }}
              >
                {shortDayName}
              </button>
            );
          })}
        </div>
        {props.error && isDaysProblem ? errorLine : <></>}
      </div>
      {props.action ? (
        <div className="flex items-start gap-2">
          {times}
          {/* Level with the times, under the height of their labels. */}
          <div className="pt-6">{props.action}</div>
        </div>
      ) : (
        times
      )}
      {props.error && !isDaysProblem ? errorLine : <></>}
      {props.children}
    </div>
  );
};

export default HoursOnDays;
