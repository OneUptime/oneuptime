import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Select from "Common/Types/BaseDatabase/Select";
import OneUptimeDate from "Common/Types/Date";
import ObjectID from "Common/Types/ObjectID";
import {
  FoldedSectionItem,
  foldedSectionItem,
} from "Common/UI/Components/FoldedSection/FoldedSectionItem";
import { ModelField } from "Common/UI/Components/Forms/ModelForm";
import CardModelDetail from "Common/UI/Components/ModelDetail/CardModelDetail";
import Field from "Common/UI/Components/ModelDetail/Field";
import FieldType from "Common/UI/Components/Types/FieldType";
import { describeServiceHours } from "Common/UI/Utils/ServiceHoursText";
import { ServiceHoursOfRecord } from "Common/Utils/ServiceHours";
import {
  Translator,
  getGlobalTranslator,
  translationKey,
} from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { ReactElement, useMemo } from "react";
import {
  SERVICE_HOURS_CHOICES,
  SERVICE_HOURS_TITLE,
  ServiceHoursChoice,
  getServiceHoursFormFields,
} from "./ServiceHoursFormFields";
// Draws the hours in the card's dialog.
import "./ServiceHoursPicker";

export const SERVICE_HOURS_CARD_DESCRIPTION: string = translationKey(
  "Measure only the hours you serve your customers, such as Monday to Saturday from 08:00 to 20:00, instead of around the clock.",
);
export const EDIT_SERVICE_HOURS: string = translationKey("Edit Service Hours");
export const COUNTED_HOURS_TITLE: string = translationKey("Counted Hours");

export interface ComponentProps<TEntity extends BaseModel> {
  // An SLO, or a status page.
  modelType: { new (): TEntity };
  modelId: ObjectID;
  // The card's own name, which its form is told apart by.
  name: string;
  onSaveSuccess?: (() => void) | undefined;
  // The hours, each time they are read: for a fold that names them.
  onRead?: ((record: ServiceHoursOfRecord) => void) | undefined;
}

/*
 * The card as a folded section names it: "Service Hours: Mon–Fri
 * 09:00–17:00", or its name alone around the clock and until it is read.
 */
export const getServiceHoursFoldedItem: (
  record: ServiceHoursOfRecord | null,
) => FoldedSectionItem = (
  record: ServiceHoursOfRecord | null,
): FoldedSectionItem => {
  const hours: string | null = describeServiceHours(record, {
    translator: getGlobalTranslator(),
    use12HourFormat: OneUptimeDate.getUserPrefers12HourFormat(),
    withTimezone: false,
  });

  return foldedSectionItem(SERVICE_HOURS_TITLE, {
    isSet: Boolean(hours),
    value: hours || undefined,
  });
};

/*
 * THE HOURS A RECORD'S NUMBERS ARE MEASURED OVER (#1599): around the clock,
 * or its service hours. One line, and one dialog to change it.
 */
const ServiceHoursCard: <TEntity extends BaseModel>(
  props: ComponentProps<TEntity>,
) => ReactElement = <TEntity extends BaseModel>(
  props: ComponentProps<TEntity>,
): ReactElement => {
  const translator: Translator = useTranslator();

  // Built once: they carry the full list of time zones.
  const formFields: Array<ModelField<TEntity>> = useMemo((): Array<
    ModelField<TEntity>
  > => {
    return getServiceHoursFormFields<TEntity>();
  }, []);

  return (
    <CardModelDetail<TEntity>
      name={props.name}
      cardProps={{
        title: SERVICE_HOURS_TITLE,
        description: SERVICE_HOURS_CARD_DESCRIPTION,
      }}
      isEditable={true}
      editButtonText={EDIT_SERVICE_HOURS}
      editModalTitle={EDIT_SERVICE_HOURS}
      formFields={formFields}
      onSaveSuccess={props.onSaveSuccess}
      modelDetailProps={{
        showDetailsInNumberOfColumns: 1,
        modelType: props.modelType,
        // The card itself is #service-hours, after its title.
        id: "model-detail-service-hours",
        modelId: props.modelId,
        selectMoreFields: {
          serviceHoursTimezone: true,
          serviceHoursHolidayCalendarId: true,
        } as unknown as Select<TEntity>,
        onItemLoaded: (record: TEntity): void => {
          props.onRead?.(record as ServiceHoursOfRecord);
        },
        fields: [
          {
            field: { serviceHours: true },
            title: COUNTED_HOURS_TITLE,
            fieldType: FieldType.Element,
            getElement: (record: TEntity): ReactElement => {
              const hours: string | null = describeServiceHours(
                record as ServiceHoursOfRecord,
                {
                  translator: translator,
                  use12HourFormat: OneUptimeDate.getUserPrefers12HourFormat(),
                },
              );
              const { title, description } =
                SERVICE_HOURS_CHOICES[
                  hours
                    ? ServiceHoursChoice.ServiceHours
                    : ServiceHoursChoice.AroundTheClock
                ];

              return (
                <div className="space-y-1" data-testid="service-hours-shown">
                  <p className="font-medium text-gray-900">
                    {hours || translator.translateText(title)}
                  </p>
                  <p className="text-gray-500">
                    {translator.translateText(description)}
                  </p>
                </div>
              );
            },
          },
        ] as unknown as Array<Field<TEntity>>,
      }}
    />
  );
};

export default ServiceHoursCard;
