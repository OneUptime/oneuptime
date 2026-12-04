import { HolidayCalendarChoice } from "./UseHolidayCalendars";
import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import ObjectID from "Common/Types/ObjectID";
import Dropdown, {
  DropdownOption,
  DropdownValue,
} from "Common/UI/Components/Dropdown/Dropdown";
import FieldLabelElement from "Common/UI/Components/Forms/Fields/FieldLabel";
import Link from "Common/UI/Components/Link/Link";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement, useId } from "react";

/*
 * A schedule layer's Holidays (#12639): the holiday calendar whose holidays
 * nobody in the layer is on call on, or none. Under its active hours, since
 * it is one more time the layer is off: the layers below take over, and its
 * turns go on as they would have.
 *
 * The calendars are the project's, kept on their own page: with none yet,
 * the field says so and links to it, in a new tab, so the layer being edited
 * is kept.
 */

// The choice of no calendar: the layer is on call on holidays too.
export const NO_HOLIDAY_CALENDAR: string = "none";

export const LAYER_HOLIDAYS_TITLE: string = translationKey("Holidays");

export const LAYER_HOLIDAYS_DESCRIPTION: string = translationKey(
  "Nobody in this layer is on call on the holidays of the calendar you pick. Lower layers take over, and turns go on as usual.",
);

export interface ComponentProps {
  // The project's calendars, by name; null while they are read.
  calendars: Array<HolidayCalendarChoice> | null;
  value: ObjectID | string | null | undefined;
  disabled?: boolean | undefined;
  onChange: (holidayCalendarId: ObjectID | null) => void;
}

// The menu's choices: none first, then each calendar by its own name.
export const getLayerHolidaysOptions: (data: {
  calendars: Array<HolidayCalendarChoice>;
  value: string;
}) => Array<DropdownOption> = (data: {
  calendars: Array<HolidayCalendarChoice>;
  value: string;
}): Array<DropdownOption> => {
  const options: Array<DropdownOption> = [
    {
      value: NO_HOLIDAY_CALENDAR,
      label: translationKey("None: on call on holidays too"),
    },
  ];

  for (const calendar of data.calendars) {
    options.push({
      value: calendar.id.toLowerCase(),
      label: calendar.name,
      isUserContent: true,
    });
  }

  /*
   * A calendar the reader cannot see, or one not read yet: still named as
   * set, so saving the layer does not take it away unseen.
   */
  if (
    data.value &&
    !options.some((option: DropdownOption): boolean => {
      return option.value === data.value;
    })
  ) {
    options.push({
      value: data.value,
      label: translationKey("A holiday calendar"),
    });
  }

  return options;
};

const LayerHolidaysField: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const labelId: string = useId();
  const descriptionId: string = useId();

  const holidayCalendarsRoute: Route = RouteUtil.populateRouteParams(
    RouteMap[PageMap.ON_CALL_DUTY_HOLIDAY_CALENDARS] as Route,
  );

  const value: string = props.value
    ? props.value.toString().trim().toLowerCase()
    : "";

  const calendars: Array<HolidayCalendarChoice> = props.calendars || [];

  // Read, and none yet: where to add one, instead of a menu of one choice.
  const hasNoCalendars: boolean =
    props.calendars !== null && calendars.length === 0 && !value;

  const options: Array<DropdownOption> = getLayerHolidaysOptions({
    calendars: calendars,
    value: value,
  });

  const picked: DropdownOption | undefined = options.find(
    (option: DropdownOption): boolean => {
      return option.value === (value || NO_HOLIDAY_CALENDAR);
    },
  );

  return (
    <div data-testid="layer-holidays-field">
      <FieldLabelElement
        id={labelId}
        title={LAYER_HOLIDAYS_TITLE}
        description={LAYER_HOLIDAYS_DESCRIPTION}
        descriptionId={descriptionId}
        required={false}
        sideLink={
          hasNoCalendars
            ? undefined
            : {
                text: translationKey("Holiday calendars"),
                url: holidayCalendarsRoute,
                openLinkInNewTab: true,
              }
        }
      />
      <div className="mt-1.5">
        {hasNoCalendars ? (
          <p
            className="text-sm text-gray-500"
            data-testid="layer-holidays-none-yet"
          >
            {translator.translateText(
              "This project has no holiday calendars yet.",
            )}{" "}
            <Link
              to={holidayCalendarsRoute}
              openInNewTab={true}
              className="font-medium text-indigo-600 hover:underline"
            >
              {translator.translateText("Add a holiday calendar")}
            </Link>
          </p>
        ) : (
          <Dropdown
            ariaLabelledby={labelId}
            ariaDescribedby={descriptionId}
            dataTestId="layer-holidays-dropdown"
            isClearable={false}
            isLoading={props.calendars === null}
            disabled={props.disabled}
            options={options}
            value={picked}
            onChange={(picked: DropdownValue | Array<DropdownValue> | null) => {
              if (picked === null || Array.isArray(picked)) {
                return;
              }

              const id: string = picked.toString();

              props.onChange(
                id && id !== NO_HOLIDAY_CALENDAR ? new ObjectID(id) : null,
              );
            }}
          />
        )}
      </div>
    </div>
  );
};

export default LayerHolidaysField;
