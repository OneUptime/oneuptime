import PageComponentProps from "../PageComponentProps";
import HolidayCalendarLinkCard from "../../Components/OnCallPolicy/HolidayCalendar/HolidayCalendarLinkCard";
import { getHolidayCalendarLock } from "../../Components/OnCallPolicy/HolidayCalendar/HolidayCalendarLock";
import { getHolidayDatesText } from "../../Components/OnCallPolicy/HolidayCalendar/HolidayDatesText";
import Holiday from "Common/Models/DatabaseModels/Holiday";
import HolidayCalendar from "Common/Models/DatabaseModels/HolidayCalendar";
import Query from "Common/Types/BaseDatabase/Query";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { isNameTakenRefusal } from "Common/Types/Database/UniqueName";
import ObjectID from "Common/Types/ObjectID";
import HolidayCalendarUtil from "Common/Types/OnCallDutyPolicy/HolidayCalendar";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import CardModelDetail from "Common/UI/Components/ModelDetail/CardModelDetail";
import ModelTable from "Common/UI/Components/ModelTable/ModelTable";
import FieldType from "Common/UI/Components/Types/FieldType";
import Navigation from "Common/UI/Utils/Navigation";
import { ModelAction } from "Common/UI/Utils/PermissionGate";
import ProjectUtil from "Common/UI/Utils/Project";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useState,
} from "react";

/*
 * A holiday calendar's page (#12639): its name, its holidays - those typed
 * in, which anyone who may edit every schedule of the project can add to,
 * change and delete (HolidayCalendarLock) - and the calendar link it
 * follows, with the holidays read from it, which only the link changes.
 *
 * A holiday is whole days, from its first to its last, on the clock of each
 * schedule and rule that reads it: Christmas Day is Christmas Day in
 * Copenhagen and in New York alike.
 */

const HOLIDAYS_TABLE_ID: string = "holiday-calendar-holidays-table";
const LINK_HOLIDAYS_TABLE_ID: string = "holiday-calendar-link-holidays-table";

const HolidayCalendarView: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const translator: Translator = useTranslator();
  const modelId: ObjectID = Navigation.getLastParamAsObjectID();
  const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

  // The link's holidays were read again, replaced or forgotten.
  const [linkHolidaysRefreshToggle, setLinkHolidaysRefreshToggle] =
    useState<string>("");

  // Why the reader may not change what every team's schedules can follow.
  const editCalendarLock: string | undefined = getHolidayCalendarLock(
    new HolidayCalendar(),
    ModelAction.Update,
  );
  const editHolidayLock: string | undefined = getHolidayCalendarLock(
    new Holiday(),
    ModelAction.Update,
  );
  const deleteHolidayLock: string | undefined = getHolidayCalendarLock(
    new Holiday(),
    ModelAction.Delete,
  );

  const getDatesElement: (item: Holiday) => ReactElement = (
    item: Holiday,
  ): ReactElement => {
    return (
      <span className="text-sm text-gray-900">
        {getHolidayDatesText({
          startsOn: item.startsOn || "",
          endsOn: item.endsOn || item.startsOn || "",
          translator: translator,
        })}
      </span>
    );
  };

  return (
    <Fragment>
      <CardModelDetail<HolidayCalendar>
        name="Holiday Calendar > Holiday Calendar Details"
        cardProps={{
          title: "Holiday Calendar Details",
        }}
        isEditable={true}
        editLock={
          editCalendarLock
            ? { isAllowed: false, disabledReason: editCalendarLock }
            : undefined
        }
        formFields={[
          {
            field: {
              name: true,
            },
            title: "Name",
            fieldType: FormFieldSchemaType.Text,
            required: true,
            placeholder: "Denmark",
            hideColumnDescription: true,
            validation: {
              minLength: 1,
              maxLength: 100,
            },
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
            hideColumnDescription: true,
          },
        ]}
        modelDetailProps={{
          showDetailsInNumberOfColumns: 2,
          modelType: HolidayCalendar,
          id: "model-detail-holiday-calendar",
          fields: [
            /*
             * Drawn as the card's record line, not a row: its ID, who
             * created the calendar and who last changed it.
             */
            {
              field: {
                _id: true,
              },
              title: "Holiday Calendar ID",
              fieldType: FieldType.ObjectID,
            },
            {
              field: {
                name: true,
              },
              title: "Name",
            },
            {
              field: {
                description: true,
              },
              title: "Description",
            },
          ],
          modelId: modelId,
        }}
      />

      <ModelTable<Holiday>
        modelType={Holiday}
        id={HOLIDAYS_TABLE_ID}
        name="Holiday Calendar > Holidays"
        userPreferencesKey={HOLIDAYS_TABLE_ID}
        singularName="Holiday"
        pluralName="Holidays"
        createVerb="Add"
        isDeleteable={true}
        getDeleteDisabledReason={(): string | undefined => {
          return deleteHolidayLock;
        }}
        isEditable={true}
        getEditDisabledReason={(): string | undefined => {
          return editHolidayLock;
        }}
        isCreateable={true}
        createDisabledReason={getHolidayCalendarLock(
          new Holiday(),
          ModelAction.Create,
        )}
        isViewable={false}
        query={
          {
            holidayCalendarId: modelId,
            isFromCalendarLink: false,
          } as Query<Holiday>
        }
        onBeforeCreate={async (item: Holiday): Promise<Holiday> => {
          item.holidayCalendarId = modelId;

          if (projectId) {
            item.projectId = projectId;
          }

          return item;
        }}
        cardProps={{
          title: "Holidays",
          description:
            "The days nobody in a layer off on this calendar is on call, and an on-call rule leaving it out of its working hours does not page: whole days, on each schedule's and rule's own clock.",
        }}
        noItemsMessage="No holidays typed in. Add one, or follow a public holiday calendar's link below."
        sortBy="startsOn"
        sortOrder={SortOrder.Ascending}
        selectMoreFields={{
          endsOn: true,
        }}
        formFields={[
          {
            field: {
              name: true,
            },
            title: "Name",
            fieldType: FormFieldSchemaType.Text,
            required: true,
            placeholder: "Christmas Day",
            hideColumnDescription: true,
            validation: {
              minLength: 1,
              maxLength: 100,
            },
          },
          {
            field: {
              startsOn: true,
            },
            title: "First day",
            fieldType: FormFieldSchemaType.Date,
            required: true,
            hideColumnDescription: true,
          },
          {
            field: {
              endsOn: true,
            },
            title: "Final day",
            description:
              "For a holiday of more than one day. Empty: it is one day.",
            fieldType: FormFieldSchemaType.Date,
            required: false,
            customValidation: (values: FormValues<Holiday>): string | null => {
              const startsOn: unknown = values.startsOn;
              const endsOn: unknown = values.endsOn;

              if (
                HolidayCalendarUtil.isDate(startsOn) &&
                HolidayCalendarUtil.isDate(endsOn) &&
                endsOn < startsOn
              ) {
                const problem: string = translationKey(
                  "The last day is before the first.",
                );

                return translator.translateText(problem) || problem;
              }

              return null;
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
            type: FieldType.Text,
          },
          {
            field: {
              startsOn: true,
            },
            title: "Days",
            type: FieldType.Element,
            getElement: getDatesElement,
          },
        ]}
      />

      <HolidayCalendarLinkCard
        calendarId={modelId}
        onHolidaysChanged={() => {
          setLinkHolidaysRefreshToggle((previous: string): string => {
            return String(Number(previous || 0) + 1);
          });
        }}
      />

      <ModelTable<Holiday>
        modelType={Holiday}
        id={LINK_HOLIDAYS_TABLE_ID}
        name="Holiday Calendar > Holidays from the Calendar Link"
        userPreferencesKey={LINK_HOLIDAYS_TABLE_ID}
        singularName="Holiday"
        pluralName="Holidays"
        isDeleteable={false}
        isEditable={false}
        isCreateable={false}
        isViewable={false}
        refreshToggle={linkHolidaysRefreshToggle}
        query={
          {
            holidayCalendarId: modelId,
            isFromCalendarLink: true,
          } as Query<Holiday>
        }
        cardProps={{
          title: "Holidays from the Calendar Link",
          description:
            "The all-day events of the calendar link, read every day. Change them in the calendar itself.",
        }}
        noItemsMessage="No holidays read from a calendar link."
        sortBy="startsOn"
        sortOrder={SortOrder.Ascending}
        selectMoreFields={{
          endsOn: true,
        }}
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
            type: FieldType.Text,
          },
          {
            field: {
              startsOn: true,
            },
            title: "Days",
            type: FieldType.Element,
            getElement: getDatesElement,
          },
        ]}
      />
    </Fragment>
  );
};

export default HolidayCalendarView;
