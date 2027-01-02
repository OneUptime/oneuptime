import PageComponentProps from "../PageComponentProps";
import { getHolidayCalendarLock } from "../../Components/OnCallPolicy/HolidayCalendar/HolidayCalendarLock";
import {
  HolidayCalendarLinkHealth,
  getHolidayCalendarLinkHealth,
  getHolidayCalendarLinkProblem,
  readHolidayCalendarNow,
} from "../../Components/OnCallPolicy/HolidayCalendar/HolidayCalendarStatus";
import HolidayCalendar from "Common/Models/DatabaseModels/HolidayCalendar";
import Route from "Common/Types/API/Route";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { isNameTakenRefusal } from "Common/Types/Database/UniqueName";
import { FormFieldCollapsibleSection } from "Common/UI/Components/Forms/Types/Field";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import { getAdvancedFormSection } from "Common/UI/Components/Forms/Utils/AdvancedFormSection";
import IsolatedLine from "Common/UI/Components/IsolatedText/IsolatedLine";
import { ModalType } from "Common/UI/Components/ModelTable/BaseModelTable";
import ModelTable from "Common/UI/Components/ModelTable/ModelTable";
import Pill from "Common/UI/Components/Pill/Pill";
import { drawsItsOwnLines } from "Common/UI/Components/Table/ColumnLineText";
import FieldType from "Common/UI/Components/Types/FieldType";
import Navigation from "Common/UI/Utils/Navigation";
import { ModelAction } from "Common/UI/Utils/PermissionGate";
import {
  getGlobalTranslator,
  translationKey,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useState,
} from "react";

/*
 * On-Call > Holiday Calendars (#12639): the days a team does not work, kept
 * once for the whole project, where each person needed an override for each
 * holiday.
 *
 *   - A schedule layer can be off on a calendar's holidays (the Holidays of
 *     its form): nobody in it is on call on them, and the layers below take
 *     over. Whoever joins the layer later is off on them too.
 *   - An on-call rule that pages during working hours can leave them out:
 *     what it matches on a holiday is paged about on the next working day.
 *   - An SLO's or a status page's service hours can leave them out: nothing
 *     that happens on a holiday counts in their uptime (#1599).
 *
 * Adding one asks for its name; its link, under More fields, makes it follow
 * a public holiday calendar (read at once, then every day). Its page lists
 * its holidays, and takes more typed in.
 *
 * Every team's schedules can follow a calendar, so adding and deleting one is
 * locked, saying why, for somebody whose permission covers only some
 * schedules (HolidayCalendarLock).
 */

// Built once: BasicForm folds the fields next to each other that carry it.
const moreFields: FormFieldCollapsibleSection<HolidayCalendar> =
  getAdvancedFormSection<HolidayCalendar>();

export const HOLIDAY_CALENDARS_TABLE_ID: string = "holiday-calendars-table";

export const HOLIDAY_CALENDARS_DOCS_ROUTE: string = "/docs/on-call/schedules";

const HolidayCalendars: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const translator: Translator = useTranslator();
  const [refreshToggle, setRefreshToggle] = useState<string>("");

  const deleteLock: string | undefined = getHolidayCalendarLock(
    new HolidayCalendar(),
    ModelAction.Delete,
  );

  return (
    <Fragment>
      <ModelTable<HolidayCalendar>
        modelType={HolidayCalendar}
        id={HOLIDAY_CALENDARS_TABLE_ID}
        name="On-Call > Holiday Calendars"
        userPreferencesKey={HOLIDAY_CALENDARS_TABLE_ID}
        singularName="Holiday Calendar"
        pluralName="Holiday Calendars"
        isDeleteable={true}
        getDeleteDisabledReason={(): string | undefined => {
          return deleteLock;
        }}
        // Created here; its name and description are edited on its own page.
        isEditable={false}
        isCreateable={true}
        createDisabledReason={getHolidayCalendarLock(
          new HolidayCalendar(),
          ModelAction.Create,
        )}
        isViewable={true}
        viewPageRoute={Navigation.getCurrentRoute()}
        showRefreshButton={true}
        refreshToggle={refreshToggle}
        documentationLink={new Route(HOLIDAY_CALENDARS_DOCS_ROUTE)}
        cardProps={{
          title: "Holiday Calendars",
          description:
            "The days your team does not work. Pick a calendar in a schedule layer, in an on-call rule's working hours or in service hours, and its holidays are left out.",
        }}
        noItemsMessage="No holiday calendars yet. Create one, add its holidays or a public holiday calendar's link, and pick it in your schedule layers."
        sortBy="name"
        sortOrder={SortOrder.Ascending}
        selectMoreFields={{
          calendarHost: true,
          lastReadAt: true,
          lastReadError: true,
          lastReadHttpStatus: true,
        }}
        /*
         * A new calendar with a link is read at once, so its holidays are
         * there when its page opens. The Workers would read it within a
         * minute anyway: a read that is refused here is no failure.
         */
        onCreateSuccess={async (
          item: HolidayCalendar,
          modalType?: ModalType,
        ): Promise<HolidayCalendar> => {
          if (modalType === ModalType.Create && item.id && item.calendarHost) {
            try {
              await readHolidayCalendarNow(item.id);
            } catch {
              // Read within a minute by the Workers.
            }

            setRefreshToggle((previous: string): string => {
              return String(Number(previous || 0) + 1);
            });
          }

          return item;
        }}
        formFields={[
          {
            field: {
              name: true,
            },
            title: "Name",
            description:
              "The name schedule layers and on-call rules pick it by.",
            fieldType: FormFieldSchemaType.Text,
            required: true,
            placeholder: "Denmark",
            validation: {
              minLength: 1,
              maxLength: 100,
            },
            // Another calendar's name, said under the field.
            ownsServerError: isNameTakenRefusal,
          },
          {
            field: {
              description: true,
            },
            title: "Description",
            fieldType: FormFieldSchemaType.LongText,
            required: false,
            placeholder: "Public holidays of our Copenhagen office.",
            collapsibleSection: moreFields,
          },
          {
            field: {
              calendarUrl: true,
            },
            title: "Calendar Link",
            // translationKey: the extractor skips copy with a link scheme in it.
            description: translationKey(
              "Optional: the iCal link (https:// or webcal://) of a public holiday calendar, read daily for its holidays. Stored encrypted and never shown again.",
            ),
            fieldType: FormFieldSchemaType.Text,
            required: false,
            placeholder:
              "https://calendar.google.com/calendar/ical/.../public/basic.ics",
            // Never read back, so an edit could only blank it: its page changes it.
            doNotShowWhenEditing: true,
            collapsibleSection: moreFields,
            customValidation: (
              values: FormValues<HolidayCalendar>,
            ): string | null => {
              const problem: string | null = getHolidayCalendarLinkProblem(
                values.calendarUrl,
                { isRequired: false },
              );

              return problem
                ? getGlobalTranslator().translateText(problem) || problem
                : null;
            },
          },
        ]}
        filters={[
          {
            field: {
              name: true,
            },
            title: "Name",
            type: FieldType.Text,
          },
        ]}
        columns={[
          {
            field: {
              name: true,
            },
            title: "Name",
            type: FieldType.Element,
            // The host under the name: the name reads its own way, the cell the page's.
            getLineText: drawsItsOwnLines,
            getElement: (item: HolidayCalendar): ReactElement => {
              return (
                <div className="min-w-0" data-testid="holiday-calendar-name">
                  <IsolatedLine
                    text={item.name || ""}
                    className="truncate text-sm font-medium text-gray-900"
                  />
                  {item.calendarHost ? (
                    <IsolatedLine
                      text={item.calendarHost}
                      className="truncate text-xs text-gray-500"
                    />
                  ) : (
                    <></>
                  )}
                </div>
              );
            },
            getExportValue: (item: HolidayCalendar): string => {
              return item.name || "";
            },
          },
          {
            field: {
              lastReadError: true,
            },
            title: "Calendar Link",
            type: FieldType.Element,
            disableSort: true,
            getElement: (item: HolidayCalendar): ReactElement => {
              const health: HolidayCalendarLinkHealth =
                getHolidayCalendarLinkHealth(item);

              const reason: string = translator.translateTemplate(
                health.reason,
                health.reasonValues,
              );

              if (health.key === "none") {
                return (
                  <span className="text-sm text-gray-500">
                    {translator.translateText(health.label)}
                  </span>
                );
              }

              // Why a link is not working is what to fix: said under the pill.
              return (
                <div
                  className="min-w-0 max-w-xs space-y-1"
                  data-testid="holiday-calendar-link-status"
                >
                  <Pill
                    color={health.color}
                    text={health.label}
                    tooltip={reason}
                    isTooltipUserContent={true}
                  />
                  {health.key === "failing" ? (
                    <p className="whitespace-normal text-xs text-gray-600">
                      {reason}
                    </p>
                  ) : (
                    <></>
                  )}
                </div>
              );
            },
          },
        ]}
      />
    </Fragment>
  );
};

export default HolidayCalendars;
