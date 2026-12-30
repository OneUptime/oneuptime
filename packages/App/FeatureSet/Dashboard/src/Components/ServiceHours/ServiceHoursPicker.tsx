import RestrictionTimes from "Common/Types/OnCallDutyPolicy/RestrictionTimes";
import WorkingHours, {
  SimpleWorkingHours,
} from "Common/Types/OnCallDutyPolicy/WorkingHours";
import IconProp from "Common/Types/Icon/IconProp";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import RadioButtons, {
  RadioButton,
} from "Common/UI/Components/RadioButtons/GroupRadioButtons";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";
import HoursOnDays, { HOURS_EVERY_DAY } from "../OnCallRule/HoursOnDays";
import { DEFAULT_SIMPLE_WORKING_HOURS } from "../OnCallRule/WorkingHoursPicker";
import {
  SERVICE_HOURS_CHOICES,
  ServiceHoursChoice,
  ServiceHoursElement,
  setServiceHoursElement,
} from "./ServiceHoursFormFields";

export const ADD_SERVICE_HOURS: string = translationKey("Add More Hours");
export const REMOVE_SERVICE_HOURS: string =
  translationKey("Remove These Hours");

export const SERVICE_HOURS_PICKER_TEST_ID: string = "service-hours";

export interface ComponentProps {
  // None is around the clock.
  value: RestrictionTimes | null | undefined;
  // The zone they are read and written in.
  timezone: string;
  onChange?: ((value: RestrictionTimes | null) => void) | undefined;
  error?: string | undefined;
  ariaLabelledby?: string | undefined;
  ariaDescribedby?: string | undefined;
}

/*
 * The rows as the record keeps them. Rows with a day missing are no hours at
 * all, for the form to refuse: hours are never saved without the row that
 * shows them.
 */
const toHours: (
  rows: Array<SimpleWorkingHours>,
  timezone: string,
) => RestrictionTimes = (
  rows: Array<SimpleWorkingHours>,
  timezone: string,
): RestrictionTimes => {
  const isWithoutDay: boolean = rows.some((row: SimpleWorkingHours) => {
    return row.days.length === 0;
  });

  return WorkingHours.fromRows({
    rows: isWithoutDay ? [] : rows,
    timezone: timezone,
  });
};

/*
 * WHICH HOURS COUNT: around the clock, or only during service hours - then
 * the days and times, in as many rows as they differ in: Monday to Saturday,
 * 08:00 to 20:00, and Sunday, 09:00 to 19:00 (#1599).
 */
const ServiceHoursPicker: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  const stored: Array<SimpleWorkingHours> = WorkingHours.toRows({
    hours: props.value,
    timezone: props.timezone,
  });
  const [rows, setRows] = useState<Array<SimpleWorkingHours>>(
    stored.length > 0 ? stored : [DEFAULT_SIMPLE_WORKING_HOURS],
  );
  const choice: ServiceHoursChoice = props.value
    ? ServiceHoursChoice.ServiceHours
    : ServiceHoursChoice.AroundTheClock;

  /*
   * Hours changed from outside - the form reset - are shown. Rows that say
   * the same hours in another way, such as two with the same times, stay as
   * they are.
   */
  useEffect(() => {
    const shown: Array<SimpleWorkingHours> = WorkingHours.toRows({
      hours: toHours(rows, props.timezone),
      timezone: props.timezone,
    });

    if (stored.length > 0 && JSON.stringify(stored) !== JSON.stringify(shown)) {
      setRows(stored);
    }
  }, [JSON.stringify(stored)]);

  const change: (next: Array<SimpleWorkingHours>) => void = (
    next: Array<SimpleWorkingHours>,
  ): void => {
    setRows(next);
    props.onChange?.(toHours(next, props.timezone));
  };

  // For the days that have no hours yet, or a second time on the same days.
  const addRow: () => void = (): void => {
    const last: SimpleWorkingHours =
      rows[rows.length - 1] || DEFAULT_SIMPLE_WORKING_HOURS;
    const daysLeft: Array<number> = HOURS_EVERY_DAY.filter(
      (day: number): boolean => {
        return !rows.some((row: SimpleWorkingHours): boolean => {
          return row.days.includes(day);
        });
      },
    );

    change([
      ...rows,
      { ...last, days: daysLeft.length ? daysLeft : last.days },
    ]);
  };

  return (
    <div>
      <RadioButtons
        options={Object.values(ServiceHoursChoice).map(
          (value: ServiceHoursChoice): RadioButton => {
            const { title, description } = SERVICE_HOURS_CHOICES[value];

            return {
              value: value,
              title: translator.translateText(title) || title,
              description: translator.translateText(description) || description,
            };
          },
        )}
        initialValue={choice}
        onChange={(value: string): void => {
          // It hands back what it was given as it is drawn.
          if (value === choice) {
            return;
          }

          props.onChange?.(
            value === ServiceHoursChoice.ServiceHours
              ? toHours(rows, props.timezone)
              : null,
          );
        }}
        ariaLabelledby={props.ariaLabelledby}
        ariaDescribedby={props.ariaDescribedby}
        dataTestId={`${SERVICE_HOURS_PICKER_TEST_ID}-choice`}
      />
      {choice === ServiceHoursChoice.ServiceHours ? (
        <div
          className="mt-4 max-w-lg space-y-4"
          data-testid={`${SERVICE_HOURS_PICKER_TEST_ID}-rows`}
        >
          {rows.map((row: SimpleWorkingHours, index: number): ReactElement => {
            return (
              <div
                key={index}
                className={index > 0 ? "border-t border-gray-200 pt-4" : ""}
              >
                <HoursOnDays
                  testId={`${SERVICE_HOURS_PICKER_TEST_ID}-${index}`}
                  value={row}
                  endsNextDay={WorkingHours.endsNextDay(row)}
                  // The one thing a row can lack is a day.
                  error={row.days.length === 0 ? props.error : undefined}
                  onChange={(next: SimpleWorkingHours): void => {
                    change(
                      rows.map(
                        (
                          other: SimpleWorkingHours,
                          at: number,
                        ): SimpleWorkingHours => {
                          return at === index ? next : other;
                        },
                      ),
                    );
                  }}
                  action={
                    rows.length > 1 ? (
                      <Button
                        buttonStyle={ButtonStyleType.ICON}
                        icon={IconProp.Trash}
                        tooltip={REMOVE_SERVICE_HOURS}
                        dataTestId={`${SERVICE_HOURS_PICKER_TEST_ID}-${index}-remove`}
                        onClick={(): void => {
                          change(
                            rows.filter(
                              (
                                _other: SimpleWorkingHours,
                                at: number,
                              ): boolean => {
                                return at !== index;
                              },
                            ),
                          );
                        }}
                      />
                    ) : undefined
                  }
                />
              </div>
            );
          })}
          <Button
            title={ADD_SERVICE_HOURS}
            icon={IconProp.Add}
            buttonStyle={ButtonStyleType.NORMAL}
            buttonSize={ButtonSize.Small}
            dataTestId={`${SERVICE_HOURS_PICKER_TEST_ID}-add`}
            onClick={addRow}
          />
        </div>
      ) : (
        <></>
      )}
    </div>
  );
};

const draw: ServiceHoursElement = (
  data: Parameters<ServiceHoursElement>[0],
): ReturnType<ServiceHoursElement> => {
  return (
    <ServiceHoursPicker
      value={data.value}
      timezone={data.timezone}
      onChange={data.props.onChange}
      error={data.props.error}
      ariaLabelledby={data.props.ariaLabelledby}
      ariaDescribedby={data.props.ariaDescribedby}
    />
  );
};

// The form's fields are a plain module: what draws the hours is handed over here.
setServiceHoursElement(draw);

export default ServiceHoursPicker;
