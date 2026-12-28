import BaseModel from "../../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import FileModel from "../../../../Models/DatabaseModels/DatabaseBaseModel/FileModel";
import Select from "../../../../Types/BaseDatabase/Select";
import Dictionary from "../../../../Types/Dictionary";
import { JSONObject } from "../../../../Types/JSON";
import { getPeoplePickerValueKeys } from "../../PeoplePicker/PeoplePickerTypes";
import { addRuleCriteriaToSelect } from "../../RuleCriteria/RuleCriteriaLegacyFields";
import type Field from "../Types/Field";
import FormFieldSchemaType from "../Types/FormFieldSchemaType";

/*
 * WHAT A FORM READS OF THE RECORD IT OPENS ON.
 *
 * An Edit form opens on the record it changes (ModelForm), and a list's
 * Duplicate opens the same form on the record it copies
 * (ModelTable/DuplicateRowValues). Both read the columns the form's fields
 * are kept in - a people picker's are not the one its field names, and a
 * rule's conditions are a column no field names - and both hold a relation
 * by its records' ids, as the pickers do. It is worked out here for both,
 * so nothing a form keeps is in the Edit form and missing from the copy.
 */

// Whether a field keeps its picks in form values of its own, one per kind.
export function isPeoplePickerField<TBaseModel extends BaseModel>(
  field: Field<TBaseModel>,
): boolean {
  return (
    field.fieldType === FormFieldSchemaType.PeoplePicker &&
    Boolean(field.peoplePicker)
  );
}

/*
 * The columns a people picker writes: an owner rule's ownerUsers and
 * ownerTeams. None for a picker whose picks are sent as misc data.
 */
export function getPeoplePickerColumns<TBaseModel extends BaseModel>(
  model: TBaseModel,
  field: Field<TBaseModel>,
): Array<string> {
  if (!field.peoplePicker) {
    return [];
  }

  return getPeoplePickerValueKeys(field.peoplePicker).filter(
    (key: string): boolean => {
      return model.hasColumn(key);
    },
  );
}

// The column a field names, or null for one that names none.
function getNamedColumn<TBaseModel extends BaseModel>(
  field: Field<TBaseModel>,
): string | null {
  return Object.keys(field.field || {})[0] || null;
}

/*
 * The columns the form's fields are kept in, as far as `isPermitted` lets
 * each through, and a rule's conditions.
 */
export function getFormSelect<TBaseModel extends BaseModel>(data: {
  model: TBaseModel;
  fields: Array<Field<TBaseModel>>;
  isPermitted: (column: string, field: Field<TBaseModel>) => boolean;
}): Select<TBaseModel> {
  const select: Dictionary<unknown> = {};

  for (const field of data.fields) {
    const namedColumn: string | null = getNamedColumn(field);
    const columns: Array<string> = isPeoplePickerField(field)
      ? getPeoplePickerColumns(data.model, field)
      : namedColumn
        ? [namedColumn]
        : [];

    for (const column of columns) {
      if (data.isPermitted(column, field)) {
        select[column] = true;
      }
    }
  }

  return addRuleCriteriaToSelect({
    model: data.model,
    fields: data.fields,
    select: select,
  }) as Select<TBaseModel>;
}

// How the form's relations and files are read: a file with what shows it.
export function getFormRelationSelect<TBaseModel extends BaseModel>(
  model: TBaseModel,
  fields: Array<Field<TBaseModel>>,
): Select<TBaseModel> {
  const select: Dictionary<unknown> = {};

  for (const field of fields) {
    if (isPeoplePickerField(field)) {
      for (const column of getPeoplePickerColumns(model, field)) {
        if (model.isEntityColumn(column)) {
          select[column] = true;
        }
      }

      continue;
    }

    const column: string | null = getNamedColumn(field);

    if (!column) {
      continue;
    }

    if (model.isFileColumn(column)) {
      select[column] = {
        file: true,
        _id: true,
        fileType: true,
        name: true,
      };
    } else if (model.isEntityColumn(column)) {
      select[column] = (field.field as Dictionary<unknown>)[column];
    }
  }

  return select as Select<TBaseModel>;
}

// A related record's id, when the value is one.
function getRelatedId(value: unknown): string | null {
  const id: unknown =
    value && typeof value === "object"
      ? (value as Dictionary<unknown>)["_id"]
      : undefined;

  return id ? id.toString() : null;
}

function toFileModel(value: unknown): FileModel {
  return BaseModel.fromJSON(value as JSONObject, FileModel) as FileModel;
}

/**
 * The record a form opens on, its relations held by id - which is what the
 * form's pickers hold and write - and its files as files. Only the columns
 * of `relationSelect` (getFormRelationSelect) are touched: a list that is a
 * column's own JSON may well carry ids, and is no relation.
 */
export function holdRelationsById<TBaseModel extends BaseModel>(
  model: TBaseModel,
  item: BaseModel,
  relationSelect: Select<TBaseModel>,
): void {
  const values: Dictionary<unknown> = item as unknown as Dictionary<unknown>;

  for (const column of Object.keys(relationSelect)) {
    const value: unknown = values[column];
    const isFileColumn: boolean = model.isFileColumn(column);

    if (Array.isArray(value)) {
      const ids: Array<string> = value
        .map(getRelatedId)
        .filter((id: string | null): id is string => {
          return id !== null;
        });

      if (isFileColumn) {
        values[column] = value.map(toFileModel);
      } else if (ids.length > 0) {
        values[column] = ids;
      }

      continue;
    }

    if (!value || typeof value !== "object") {
      continue;
    }

    if (isFileColumn) {
      values[column] = toFileModel(value);
    } else if (!(value instanceof FileModel)) {
      values[column] = getRelatedId(value) || value;
    }
  }
}
