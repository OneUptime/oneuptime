import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import AnalyticsBaseModel from "../../../Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import Select from "../../../Types/BaseDatabase/Select";
import Dictionary from "../../../Types/Dictionary";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import { getDisplayNameColumn } from "../../Utils/ModelDisplayName";
import PermissionGate from "../../Utils/PermissionGate";
import User from "../../Utils/User";
import { ModelField } from "../Forms/ModelForm";
import FormValues from "../Forms/Types/FormValues";

const NON_CLONABLE_KEYS: ReadonlySet<string> = new Set<string>([
  "_id",
  "id",
  "slug",
  "createdAt",
  "updatedAt",
  "deletedAt",
  "version",
  "createdByUserId",
  "createdByUser",
  "deletedByUserId",
  "deletedByUser",
]);

export const DUPLICATE_NAME_SUFFIX: string = " (Copy)";

function normalizeRelationValue(value: unknown): unknown {
  if (Array.isArray(value)) {
    const idArray: Array<string> = [];
    let isEntityArray: boolean = false;

    for (const entry of value) {
      if (entry instanceof ObjectID) {
        isEntityArray = true;
        idArray.push(entry.toString());
      } else if (entry && typeof entry === "object") {
        const rawId: unknown =
          (entry as Record<string, unknown>)["_id"] ??
          (entry as Record<string, unknown>)["id"];

        if (rawId) {
          isEntityArray = true;
          idArray.push(rawId.toString());
        }
      }
    }

    return isEntityArray ? idArray : value;
  }

  if (value instanceof ObjectID) {
    return value.toString();
  }

  if (value && typeof value === "object") {
    const rawId: unknown =
      (value as Record<string, unknown>)["_id"] ??
      (value as Record<string, unknown>)["id"];

    if (rawId && !("_type" in value)) {
      return rawId.toString();
    }
  }

  return value;
}

export function getDuplicateSelect<TBaseModel extends BaseModel>(data: {
  model: TBaseModel;
  formFields?: Array<ModelField<TBaseModel>> | undefined;
  explicitSelect?: Select<TBaseModel> | undefined;
}): Select<TBaseModel> {
  if (data.explicitSelect) {
    return data.explicitSelect;
  }

  const select: Dictionary<unknown> = {};

  const nameColumn: string | null = getDisplayNameColumn(data.model);

  if (
    nameColumn &&
    data.model.hasColumn(nameColumn) &&
    (User.isMasterAdmin() ||
      PermissionGate.canReadColumn(data.model, nameColumn))
  ) {
    select[nameColumn] = true;
  }

  for (const field of data.formFields || []) {
    if (field.doNotShowWhenCreating || field.formOnly || !field.field) {
      continue;
    }

    const keys: Array<string> = Object.keys(field.field);

    for (const key of keys) {
      if (NON_CLONABLE_KEYS.has(key) || !data.model.hasColumn(key)) {
        continue;
      }

      if (
        !User.isMasterAdmin() &&
        !PermissionGate.canReadColumn(data.model, key)
      ) {
        continue;
      }

      if (data.model.isEntityColumn(key)) {
        select[key] = { _id: true };
      } else if (!data.model.isFileColumn(key)) {
        select[key] = true;
      }
    }
  }

  return select as Select<TBaseModel>;
}

export function buildDuplicateInitialValues<
  TBaseModel extends BaseModel | AnalyticsBaseModel,
>(data: {
  model: TBaseModel;
  item: TBaseModel;
  formFields?: Array<ModelField<TBaseModel>> | undefined;
}): FormValues<TBaseModel> {
  const source: Record<string, unknown> = data.item as unknown as Record<
    string,
    unknown
  >;
  const allowedKeys: Set<string> | null =
    data.formFields && data.formFields.length > 0
      ? new Set<string>(
          data.formFields
            .filter((field: ModelField<TBaseModel>): boolean => {
              return Boolean(
                field.field && !field.doNotShowWhenCreating && !field.formOnly,
              );
            })
            .flatMap((field: ModelField<TBaseModel>): Array<string> => {
              return Object.keys(field.field || {});
            }),
        )
      : null;

  const result: JSONObject = {};
  const keysToCopy: Array<string> = allowedKeys
    ? Array.from(allowedKeys)
    : Object.keys(source);

  for (const key of keysToCopy) {
    if (NON_CLONABLE_KEYS.has(key)) {
      continue;
    }

    const rawValue: unknown = source[key];

    if (rawValue === undefined || rawValue === null) {
      continue;
    }

    result[key] = normalizeRelationValue(rawValue) as JSONObject[string];
  }

  const nameColumn: string | null =
    data.model instanceof BaseModel
      ? getDisplayNameColumn(data.model)
      : typeof source["name"] === "string"
        ? "name"
        : typeof source["title"] === "string"
          ? "title"
          : null;

  if (nameColumn) {
    const rawName: unknown = result[nameColumn] ?? source[nameColumn];

    if (typeof rawName === "string" && rawName.trim().length > 0) {
      const trimmed: string = rawName.trim();
      result[nameColumn] = trimmed.endsWith(DUPLICATE_NAME_SUFFIX)
        ? trimmed
        : `${trimmed}${DUPLICATE_NAME_SUFFIX}`;
    }
  }

  return result as FormValues<TBaseModel>;
}
