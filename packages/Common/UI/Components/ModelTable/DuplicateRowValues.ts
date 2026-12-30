import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Select from "../../../Types/BaseDatabase/Select";
import Dictionary from "../../../Types/Dictionary";
import BadDataException from "../../../Types/Exception/BadDataException";
import ObjectID from "../../../Types/ObjectID";
import ArchivedValuePicker from "../../Utils/ArchivedValuePicker";
import ModelAPI from "../../Utils/ModelAPI/ModelAPI";
import { getDisplayNameColumn } from "../../Utils/ModelDisplayName";
import PermissionGate from "../../Utils/PermissionGate";
import { fetchCopyName } from "../DuplicateModel/DuplicateName";
import { ModelField } from "../Forms/ModelForm";
import FormValues from "../Forms/Types/FormValues";
import {
  getFormRelationSelect,
  getFormSelect,
  holdRelationsById,
  isPeoplePickerField,
} from "../Forms/Utils/FormRecordColumns";
import { getPeoplePickerValueKeys } from "../PeoplePicker/PeoplePickerTypes";
import {
  getLegacyRuleCriteriaFields,
  getRuleCriteriaFieldName,
  shouldUseRuleCriteriaBuilder,
} from "../RuleCriteria/RuleCriteriaLegacyFields";

/*
 * THE COPY A ROW'S DUPLICATE OPENS.
 *
 * Where a record is one form - a rule - Duplicate opens that form filled in
 * from the row, to change before it is saved. It opens on what the Edit form
 * opens on: every column the form's fields are kept in, a rule's conditions
 * and the people and teams it adds among them, and what the page itself
 * fills in (a rule's owning teams). Saved as it opens, the copy does what
 * the original does. A record that is more than one form - a policy with its
 * escalation rules - is copied by its plan instead
 * (DuplicateModel/DuplicatePlan).
 */

/**
 * The fields of the copy's form: every one the list's form asks, on Create
 * or on Edit. What only the Edit form asks - whether a rule is on, which
 * nobody is asked for a new rule - is a setting of the original too, so the
 * copy's form shows it, on the original's answer.
 */
export function getDuplicateFormFields<TBaseModel extends BaseModel>(
  formFields: Array<ModelField<TBaseModel>>,
): Array<ModelField<TBaseModel>> {
  return formFields.filter((field: ModelField<TBaseModel>): boolean => {
    return !(field.doNotShowWhenCreating && field.doNotShowWhenEditing);
  });
}

/*
 * Picks that are no column of the record - a rule's owning teams - and that
 * this person is not shown a picker for: they stay with the original, as the
 * person could not have picked them for a rule of their own.
 */
function removeHiddenPicks<TBaseModel extends BaseModel>(
  model: TBaseModel,
  formFields: Array<ModelField<TBaseModel>>,
  values: Dictionary<unknown>,
): void {
  for (const field of formFields) {
    if (
      !isPeoplePickerField(field) ||
      !field.peoplePicker ||
      !field.showIf ||
      field.showIf(values as FormValues<TBaseModel>)
    ) {
      continue;
    }

    for (const key of getPeoplePickerValueKeys(field.peoplePicker)) {
      if (!model.hasColumn(key)) {
        delete values[key];
      }
    }
  }
}

/*
 * The columns whose values the copy picks for itself. What a rule matches is
 * no pick: a rule that asks for an archived label goes on asking for it, and
 * without that condition its copy would match every record.
 */
function getPickedColumns<TBaseModel extends BaseModel>(
  model: TBaseModel,
  formFields: Array<ModelField<TBaseModel>>,
  select: Dictionary<unknown>,
): Select<TBaseModel> {
  const picked: Dictionary<unknown> = { ...select };

  if (shouldUseRuleCriteriaBuilder(model, formFields)) {
    for (const field of getLegacyRuleCriteriaFields(formFields)) {
      delete picked[getRuleCriteriaFieldName(field) || ""];
    }
  }

  return picked as Select<TBaseModel>;
}

/**
 * What the copy's form starts with: the row's record, read now, under a name
 * of its own. A column the person may not read is left for them to fill in,
 * and an archived label or severity stays with the original, as it does on
 * every new record.
 */
export async function fetchDuplicateValues<TBaseModel extends BaseModel>(data: {
  modelType: { new (): TBaseModel };
  modelAPI: typeof ModelAPI;
  recordId: ObjectID;
  // From getDuplicateFormFields.
  formFields: Array<ModelField<TBaseModel>>;
  // Columns the form reads without a field of its own (ModelForm).
  alsoReadColumns: Array<string>;
  // What the Edit form is given beside the record's columns.
  onItemFetched?: ((item: TBaseModel) => Promise<TBaseModel>) | undefined;
}): Promise<FormValues<TBaseModel>> {
  const model: TBaseModel = new data.modelType();
  const nameColumn: string | null = getDisplayNameColumn(model);

  const isReadable: (column: string) => boolean = (column: string): boolean => {
    return (
      model.hasColumn(column) && PermissionGate.canReadColumn(model, column)
    );
  };

  const relationSelect: Select<TBaseModel> = getFormRelationSelect<TBaseModel>(
    model,
    data.formFields,
  );

  const select: Dictionary<unknown> = {
    ...(getFormSelect<TBaseModel>({
      model: model,
      fields: data.formFields,
      isPermitted: isReadable,
    }) as Dictionary<unknown>),
    ...(relationSelect as Dictionary<unknown>),
  };

  for (const column of [...data.alsoReadColumns, nameColumn]) {
    if (column && select[column] === undefined) {
      select[column] = true;
    }
  }

  for (const column of Object.keys(select)) {
    if (!isReadable(column)) {
      delete select[column];
    }
  }

  const picked: Select<TBaseModel> = getPickedColumns<TBaseModel>(
    model,
    data.formFields,
    select,
  );

  const fetched: TBaseModel | null = await data.modelAPI.getItem<TBaseModel>({
    modelType: data.modelType,
    id: data.recordId,
    select: {
      ...select,
      ...ArchivedValuePicker.getCopySelect<TBaseModel>(data.modelType, picked),
    } as Select<TBaseModel>,
  });

  if (!fetched) {
    throw new BadDataException(
      `${model.singularName || "Item"} not found. It may have been deleted.`,
    );
  }

  let original: TBaseModel = ArchivedValuePicker.withoutArchivedValues(
    fetched,
    picked,
  );

  holdRelationsById(model, original, relationSelect);

  const read: Dictionary<unknown> = {
    ...(original as unknown as Dictionary<unknown>),
  };

  if (data.onItemFetched) {
    original = await data.onItemFetched(original);
  }

  const values: Dictionary<unknown> = {};

  /*
   * What the form asked for, and what onItemFetched filled in beside it. A
   * column nobody asked for - the id, above all - is the original's own.
   */
  for (const [key, value] of Object.entries(original)) {
    if (
      value !== undefined &&
      (select[key] !== undefined || value !== read[key])
    ) {
      values[key] = value;
    }
  }

  removeHiddenPicks(model, data.formFields, values);

  if (nameColumn && typeof values[nameColumn] === "string") {
    values[nameColumn] = await fetchCopyName<TBaseModel>({
      modelType: data.modelType,
      modelAPI: data.modelAPI,
      nameColumn: nameColumn,
      name: values[nameColumn] as string,
    });
  }

  return values as FormValues<TBaseModel>;
}
