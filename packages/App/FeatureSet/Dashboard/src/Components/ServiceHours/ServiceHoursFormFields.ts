import HolidayCalendar from "Common/Models/DatabaseModels/HolidayCalendar";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import OneUptimeDate from "Common/Types/Date";
import RestrictionTimes from "Common/Types/OnCallDutyPolicy/RestrictionTimes";
import WorkingHours from "Common/Types/OnCallDutyPolicy/WorkingHours";
import type { DropdownOption } from "Common/UI/Components/Dropdown/Dropdown";
import { ModelField } from "Common/UI/Components/Forms/ModelForm";
import {
  CustomElementProps,
  FormFieldCollapsibleSection,
} from "Common/UI/Components/Forms/Types/Field";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import { describeServiceHours } from "Common/UI/Utils/ServiceHoursText";
import { ServiceHoursOfRecord } from "Common/Utils/ServiceHours";
import TimezoneUtil from "Common/UI/Utils/Timezone";
import {
  getGlobalTranslator,
  translationKey,
} from "Common/UI/Utils/TranslateTemplate";

/*
 * WHICH HOURS COUNT (#1599), in the form of an SLO and of a status page:
 * around the clock, as ever, or only during service hours.
 *
 * Picking service hours fills in what most people start from - Monday to
 * Friday, 09:00 to 17:00, in the reader's own time zone - and shows them, to
 * change: rows of days and times (ServiceHoursPicker), their zone, and the
 * holidays they leave out. Going back to "Around the clock" removes the
 * hours. The zone and the calendar stay with the record, unused.
 *
 * Kept in a plain module, as the SLO form's fields are, so App's tests can
 * read them (Tests/FeatureSetImportsStayReactFree). What draws the hours is
 * handed over by ServiceHoursPicker as it loads, and the pages that show the
 * form load it.
 */
export const SERVICE_HOURS_TITLE: string = translationKey("Service Hours");
export const SERVICE_HOURS_TIMEZONE_TITLE: string = translationKey(
  "Service Hours Timezone",
);
export const SERVICE_HOURS_HOLIDAYS_TITLE: string = translationKey("Holidays");

export const SERVICE_HOURS_TIMEZONE_DESCRIPTION: string = translationKey(
  "The time zone the service hours are in.",
);
export const SERVICE_HOURS_HOLIDAYS_DESCRIPTION: string = translationKey(
  "A holiday calendar whose holidays do not count. Add calendars under On-Call > Holiday Calendars.",
);
export const SERVICE_HOURS_HOLIDAYS_PLACEHOLDER: string = translationKey(
  "None: holidays count like any other day",
);
export const SERVICE_HOURS_NO_DAY: string = translationKey(
  "Pick at least one day.",
);

// The answers to "Service Hours", each with one line that says what it means.
export enum ServiceHoursChoice {
  AroundTheClock = "around-the-clock",
  ServiceHours = "service-hours",
}

export const SERVICE_HOURS_CHOICES: Record<
  ServiceHoursChoice,
  { title: string; description: string }
> = {
  [ServiceHoursChoice.AroundTheClock]: {
    title: translationKey("Around the clock"),
    description: translationKey("Every hour of every day counts."),
  },
  [ServiceHoursChoice.ServiceHours]: {
    title: translationKey("Only during service hours"),
    description: translationKey(
      "Nothing outside them counts, good or bad. Checks, incidents and alerts go on around the clock.",
    ),
  },
};

const asRecord: (values: unknown) => Record<string, unknown> = (
  values: unknown,
): Record<string, unknown> => {
  return (values || {}) as Record<string, unknown>;
};

const knownTimezone: (timezone: unknown) => string | undefined = (
  timezone: unknown,
): string | undefined => {
  return typeof timezone === "string" && WorkingHours.isKnownTimezone(timezone)
    ? timezone
    : undefined;
};

export const hasServiceHours: (values: unknown) => boolean = (
  values: unknown,
): boolean => {
  return Boolean(asRecord(values)["serviceHours"]);
};

/*
 * The zone the form's hours are read in: the one picked, or while there is
 * none the reader's own, which is what picking service hours fills in.
 */
export const getServiceHoursTimezone: (values: unknown) => string = (
  values: unknown,
): string => {
  return (
    knownTimezone(asRecord(values)["serviceHoursTimezone"]) ||
    OneUptimeDate.getCurrentTimezone().toString()
  );
};

/*
 * Why the form's hours cannot be saved, in the reader's words, or null. The
 * rows they are picked in can lack one thing: a day.
 */
export const getServiceHoursProblem: (values: unknown) => string | null = (
  values: unknown,
): string | null => {
  if (
    !hasServiceHours(values) ||
    !WorkingHours.getProblem({
      hours: asRecord(values)["serviceHours"] as RestrictionTimes,
      timezone: getServiceHoursTimezone(values),
    })
  ) {
    return null;
  }

  return (
    getGlobalTranslator().translateText(SERVICE_HOURS_NO_DAY) ||
    SERVICE_HOURS_NO_DAY
  );
};

// The hours in a few words on the folded line: "Mon–Fri 09:00–17:00".
export const getServiceHoursFoldedValue: (values: unknown) => string | null = (
  values: unknown,
): string | null => {
  return describeServiceHours(
    {
      ...(asRecord(values) as ServiceHoursOfRecord),
      serviceHoursTimezone: getServiceHoursTimezone(values),
    },
    {
      translator: getGlobalTranslator(),
      use12HourFormat: OneUptimeDate.getUserPrefers12HourFormat(),
      withTimezone: false,
    },
  );
};

// Hours that are picked are in the zone they were shown in.
const nameTheirTimezone: <TEntity>(
  value: unknown,
  currentValues: FormValues<TEntity>,
  setNewFormValues: (values: FormValues<TEntity>) => void,
) => void = <TEntity>(
  value: unknown,
  currentValues: FormValues<TEntity>,
  setNewFormValues: (values: FormValues<TEntity>) => void,
): void => {
  const timezone: string = getServiceHoursTimezone(currentValues);

  if (value && asRecord(currentValues)["serviceHoursTimezone"] !== timezone) {
    setNewFormValues({
      ...currentValues,
      serviceHoursTimezone: timezone,
    } as FormValues<TEntity>);
  }
};

/*
 * A new zone keeps the hours on the clock: the stored times are moments, and
 * read on the new zone's clock they would say other hours.
 */
const keepTheHoursOnTheClock: <TEntity>(
  value: unknown,
  currentValues: FormValues<TEntity>,
  setNewFormValues: (values: FormValues<TEntity>) => void,
) => void = <TEntity>(
  value: unknown,
  currentValues: FormValues<TEntity>,
  setNewFormValues: (values: FormValues<TEntity>) => void,
): void => {
  const moved: RestrictionTimes | null = WorkingHours.moveToTimezone({
    hours: asRecord(currentValues)["serviceHours"] as RestrictionTimes,
    fromTimezone: getServiceHoursTimezone(currentValues),
    toTimezone: getServiceHoursTimezone({ serviceHoursTimezone: value }),
  });

  if (moved) {
    setNewFormValues({
      ...currentValues,
      serviceHours: moved,
    } as FormValues<TEntity>);
  }
};

// The zones to pick from, worked out once: some six hundred of them.
let timezoneOptions: Array<DropdownOption> | null = null;

const getTimezoneOptions: () => Array<DropdownOption> =
  (): Array<DropdownOption> => {
    if (!timezoneOptions) {
      timezoneOptions = TimezoneUtil.getTimezoneDropdownOptions();
    }

    return timezoneOptions;
  };

type CustomElement = ReturnType<
  NonNullable<ModelField<BaseModel>["getCustomElement"]>
>;

export type ServiceHoursElement = (data: {
  value: RestrictionTimes | null | undefined;
  timezone: string;
  props: CustomElementProps;
}) => CustomElement;

let drawServiceHours: ServiceHoursElement | null = null;

export const setServiceHoursElement: (draw: ServiceHoursElement) => void = (
  draw: ServiceHoursElement,
): void => {
  drawServiceHours = draw;
};

const isNeverListedWhileFolded: () => boolean = (): boolean => {
  return false;
};

export interface ServiceHoursFormFieldsOptions<TEntity> {
  stepId?: string | undefined;
  collapsibleSection?: FormFieldCollapsibleSection<TEntity> | undefined;
}

// The three fields: the hours, and while there are any their zone and holidays.
export const getServiceHoursFormFields: <TEntity extends BaseModel>(
  options?: ServiceHoursFormFieldsOptions<TEntity>,
) => Array<ModelField<TEntity>> = <TEntity extends BaseModel>(
  options: ServiceHoursFormFieldsOptions<TEntity> = {},
): Array<ModelField<TEntity>> => {
  return [
    {
      field: { serviceHours: true },
      title: SERVICE_HOURS_TITLE,
      fieldType: FormFieldSchemaType.CustomComponent,
      // Around the clock is an answer too.
      required: false,
      hideOptionalLabel: true,
      // Each answer says what it means: the column's sentence would repeat it.
      hideColumnDescription: true,
      customValidation: getServiceHoursProblem,
      onChange: nameTheirTimezone,
      // "Service Hours: Mon–Fri 09:00–17:00"; around the clock is not named.
      isListedWhileFolded: hasServiceHours,
      getFoldedValue: getServiceHoursFoldedValue,
      getCustomElement: (
        values: FormValues<TEntity>,
        props: CustomElementProps,
      ): CustomElement => {
        if (!drawServiceHours) {
          throw new Error(
            "Service hours are shown without their control: load Components/ServiceHours/ServiceHoursPicker where the form is shown.",
          );
        }

        return drawServiceHours({
          value: asRecord(values)["serviceHours"] as RestrictionTimes | null,
          timezone: getServiceHoursTimezone(values),
          props: props,
        });
      },
      ...options,
    },
    {
      field: { serviceHoursTimezone: true },
      title: SERVICE_HOURS_TIMEZONE_TITLE,
      description: SERVICE_HOURS_TIMEZONE_DESCRIPTION,
      fieldType: FormFieldSchemaType.Dropdown,
      dropdownOptions: getTimezoneOptions(),
      required: hasServiceHours,
      showIf: hasServiceHours,
      isListedWhileFolded: isNeverListedWhileFolded,
      onChange: keepTheHoursOnTheClock,
      ...options,
    },
    {
      field: { serviceHoursHolidayCalendar: true },
      title: SERVICE_HOURS_HOLIDAYS_TITLE,
      description: SERVICE_HOURS_HOLIDAYS_DESCRIPTION,
      fieldType: FormFieldSchemaType.Dropdown,
      dropdownModal: {
        type: HolidayCalendar,
        labelField: "name",
        valueField: "_id",
      },
      placeholder: SERVICE_HOURS_HOLIDAYS_PLACEHOLDER,
      required: false,
      showIf: hasServiceHours,
      isListedWhileFolded: isNeverListedWhileFolded,
      ...options,
    },
  ] as unknown as Array<ModelField<TEntity>>;
};
