import BaseModel, {
  DatabaseBaseModelType,
} from "../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import IsNull from "../../Types/BaseDatabase/IsNull";
import NotNull from "../../Types/BaseDatabase/NotNull";
import Dictionary from "../../Types/Dictionary";
import { JSONObject } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import answerSelect from "./AnswerSelect";

/*
 * A project's records, for a test of what makes records and reads them back:
 * stands in for ModelAPI. A read answers what it selects and nothing more
 * (AnswerSelect), a page has `pageSize` records at most, and a create keeps
 * what it was sent under a new id. Deleting a record deletes those that name
 * it, as the database does.
 */

export interface ServedRecord {
  modelType: DatabaseBaseModelType;
  // By column: relations are records with an _id, or lists of them.
  values: Dictionary<unknown>;
}

interface ListRequest {
  modelType: DatabaseBaseModelType;
  query: Dictionary<unknown>;
  select: Dictionary<unknown>;
  skip: number;
  limit: number;
  sort: Dictionary<unknown>;
}

interface CreateRequest {
  modelType: DatabaseBaseModelType;
  model: BaseModel;
  miscDataProps?: JSONObject | undefined;
}

export type ServedAction = "create" | "update" | "delete";

function isMatch(value: unknown, wanted: unknown): boolean {
  const hasValue: boolean = value !== undefined && value !== null;

  if (wanted instanceof IsNull) {
    return !hasValue;
  }

  if (wanted instanceof NotNull) {
    return hasValue;
  }

  return hasValue && String(value) === String(wanted);
}

export default class ServedRecords {
  public records: Array<ServedRecord> = [];
  // Every write, in its order: "create Workflow".
  public writes: Array<string> = [];
  // What each create was told beside the record's columns.
  public miscDataProps: Array<JSONObject | undefined> = [];
  public pageSize: number = 1000;

  // Throws to refuse a write. `values` are those of the record it is about.
  public refuse: (
    action: ServedAction,
    modelType: DatabaseBaseModelType,
    values: Dictionary<unknown>,
  ) => void = (): void => {};

  // What the server does by itself once a record is made.
  public onCreated: (record: ServedRecord) => void = (): void => {};

  // Puts a record there, and answers its id.
  public add(
    modelType: DatabaseBaseModelType,
    values: Dictionary<unknown>,
  ): ObjectID {
    const id: ObjectID = ObjectID.generate();
    this.records.push({ modelType, values: { ...values, _id: id.toString() } });
    return id;
  }

  public of(modelType: DatabaseBaseModelType): Array<Dictionary<unknown>> {
    return this.records
      .filter((record: ServedRecord): boolean => {
        return record.modelType === modelType;
      })
      .map((record: ServedRecord): Dictionary<unknown> => {
        return record.values;
      });
  }

  public byId(id: ObjectID | string): Dictionary<unknown> | null {
    return (
      this.records.find((record: ServedRecord): boolean => {
        return record.values["_id"] === id.toString();
      })?.values || null
    );
  }

  public async getItem(request: {
    modelType: DatabaseBaseModelType;
    id: ObjectID;
    select: Dictionary<unknown>;
  }): Promise<BaseModel | null> {
    const record: Dictionary<unknown> | null = this.byId(request.id);

    return (
      record &&
      answerSelect({
        modelType: request.modelType,
        record: record,
        select: request.select,
      })
    );
  }

  public async getList(request: ListRequest): Promise<{
    data: Array<BaseModel>;
    count: number;
    skip: number;
    limit: number;
  }> {
    const found: Array<Dictionary<unknown>> = this.of(request.modelType).filter(
      (record: Dictionary<unknown>): boolean => {
        return Object.keys(request.query).every((column: string): boolean => {
          return isMatch(record[column], request.query[column]);
        });
      },
    );

    return {
      data: found
        .slice(
          request.skip,
          request.skip + Math.min(request.limit, this.pageSize),
        )
        .map((record: Dictionary<unknown>): BaseModel => {
          return answerSelect({
            modelType: request.modelType,
            record: record,
            select: request.select,
          });
        }),
      count: found.length,
      skip: request.skip,
      limit: request.limit,
    };
  }

  public async create(request: CreateRequest): Promise<{ data: BaseModel }> {
    const values: Dictionary<unknown> = {};

    for (const column of request.model.getTableColumns().columns) {
      const value: unknown = request.model.getValue(column);

      if (value !== undefined) {
        values[column] = value;
      }
    }

    this.write("create", request.modelType, values);
    this.miscDataProps.push(request.miscDataProps);

    const id: ObjectID = this.add(request.modelType, values);
    this.onCreated(this.records[this.records.length - 1]!);

    const answer: BaseModel = new request.modelType();

    for (const column of Object.keys(values)) {
      answer.setValue(column, values[column] as never);
    }

    answer.id = id;

    return { data: answer };
  }

  public async updateById(request: {
    modelType: DatabaseBaseModelType;
    id: ObjectID;
    data: JSONObject;
  }): Promise<void> {
    const record: Dictionary<unknown> = this.byId(request.id)!;

    this.write("update", request.modelType, record);

    const changed: BaseModel = BaseModel.fromJSONObject(
      { ...request.data },
      request.modelType,
    );

    for (const column of Object.keys(request.data)) {
      record[column] = changed.getValue(column);
    }
  }

  public async deleteItem(request: {
    modelType: DatabaseBaseModelType;
    id: ObjectID;
  }): Promise<void> {
    this.write("delete", request.modelType, this.byId(request.id) || {});

    const deletedId: string = request.id.toString();

    this.records = this.records.filter((record: ServedRecord): boolean => {
      return !Object.values(record.values).some((value: unknown): boolean => {
        return String(value) === deletedId;
      });
    });
  }

  private write(
    action: ServedAction,
    modelType: DatabaseBaseModelType,
    values: Dictionary<unknown>,
  ): void {
    this.refuse(action, modelType, values);
    this.writes.push(`${action} ${new modelType().singularName}`);
  }
}
