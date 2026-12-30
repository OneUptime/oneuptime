import BaseModel from "../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Dictionary from "../../Types/Dictionary";
import { JSONObject } from "../../Types/JSON";

/*
 * A record as the API answers it for a select: the id, and the selected
 * columns alone, each null where the record has none. So a test of what
 * reads a record sees what that code asked for, and nothing it forgot.
 */

function pick(value: unknown, select: unknown): unknown {
  if (value === undefined || value === null) {
    return null;
  }

  if (Array.isArray(value)) {
    return value.map((entry: unknown): unknown => {
      return pick(entry, select);
    });
  }

  // `true` on a relation is answered with its id (a select's shorthand).
  const columns: Dictionary<unknown> = (
    typeof select === "object" && select !== null ? select : {}
  ) as Dictionary<unknown>;
  const record: Dictionary<unknown> = value as Dictionary<unknown>;
  const answer: Dictionary<unknown> = { _id: record["_id"] };

  for (const column of Object.keys(columns)) {
    if (column !== "_id") {
      answer[column] = record[column] ?? null;
    }
  }

  return answer;
}

export default function answerSelect<TBaseModel extends BaseModel>(data: {
  modelType: { new (): TBaseModel };
  // The record's columns by name, its relations as records with an _id.
  record: Dictionary<unknown>;
  select: unknown;
}): TBaseModel {
  const model: TBaseModel = new data.modelType();
  const select: Dictionary<unknown> = data.select as Dictionary<unknown>;
  const answer: Dictionary<unknown> = { _id: data.record["_id"] };

  for (const column of Object.keys(select)) {
    if (column === "_id") {
      continue;
    }

    if (!model.hasColumn(column)) {
      throw new Error(`${model.tableName} has no column ${column}.`);
    }

    const value: unknown = data.record[column] ?? null;

    answer[column] =
      model.isEntityColumn(column) || model.isFileColumn(column)
        ? pick(value, select[column])
        : JSON.parse(JSON.stringify(value));
  }

  return BaseModel.fromJSON(answer as JSONObject, data.modelType) as TBaseModel;
}
