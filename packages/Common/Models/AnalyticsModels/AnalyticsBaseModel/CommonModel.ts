// This model will be extended by BaseModel and Nested Mdoel
import AnalyticsTableColumn from "../../../Types/AnalyticsDatabase/TableColumn";
import TableColumnType from "../../../Types/AnalyticsDatabase/TableColumnType";
import GreaterThan from "../../../Types/BaseDatabase/GreaterThan";
import GreaterThanOrEqual from "../../../Types/BaseDatabase/GreaterThanOrEqual";
import GreaterThanOrNull from "../../../Types/BaseDatabase/GreaterThanOrNull";
import InBetween from "../../../Types/BaseDatabase/InBetween";
import Includes from "../../../Types/BaseDatabase/Includes";
import IncludesNone from "../../../Types/BaseDatabase/IncludesNone";
import LessThan from "../../../Types/BaseDatabase/LessThan";
import LessThanOrEqual from "../../../Types/BaseDatabase/LessThanOrEqual";
import LessThanOrNull from "../../../Types/BaseDatabase/LessThanOrNull";
import NotEqual from "../../../Types/BaseDatabase/NotEqual";
import Search from "../../../Types/BaseDatabase/Search";
import { CompareType } from "../../../Types/Database/CompareBase";
import OneUptimeDate from "../../../Types/Date";
import BadDataException from "../../../Types/Exception/BadDataException";
import { JSONArray, JSONObject, JSONValue } from "../../../Types/JSON";
import JSONFunctions from "../../../Types/JSONFunctions";
import ObjectID from "../../../Types/ObjectID";

export type RecordValue =
  | ObjectID
  | string
  | number
  | boolean
  | Date
  | Search<string>
  | NotEqual<CompareType>
  | GreaterThan<CompareType>
  | InBetween<CompareType>
  | Includes
  | IncludesNone
  | Date
  | LessThan<CompareType>
  | LessThanOrEqual<CompareType>
  | GreaterThanOrEqual<CompareType>
  | GreaterThanOrNull<CompareType>
  | LessThanOrNull<CompareType>
  | Array<number>
  | Array<string>
  | Array<ObjectID>
  | Array<CommonModel>
  | JSONObject
  | CommonModel;

export type Record = Array<RecordValue | Record>;

const FAST_CLONE_ALLOWED_KEYS: ReadonlySet<string> = new Set<string>([
  "data",
  "_tableColumns",
  "_tableColumnsByKey",
  "_tenantColumn",
  "_columnAccessControlMap",
  "_enableWorkflowOn",
  "_accessControl",
  "_tableEngine",
  "_enableRealtimeEventsOn",
  "_primaryKeys",
  "_partitionKey",
  "_shardingKey",
  "_tableSettings",
  "_sortKeys",
  "_defaultSortColumn",
  "_singularName",
  "_pluralName",
  "_tableBillingAccessControl",
  "_allowAccessIfSubscriptionIsUnpaid",
  "_tableName",
  "_crudApiPath",
  "_enableDocumentation",
  "_tableDescription",
  "_isMasterAdminApiDocs",
  "_projections",
  "_materializedViews",
  "_enableMCP",
  "_ttlExpression",
]);

const fastTemplateCache: WeakMap<{ new (): CommonModel }, CommonModel | null> =
  new WeakMap();

export default class CommonModel {
  public static readonly FAST_CLONE_SYMBOL: unique symbol = Symbol(
    "CommonModelFastClone",
  );

  protected data: JSONObject = {};

  private _tableColumns: Array<AnalyticsTableColumn> = [];
  protected _tableColumnsByKey: Map<string, AnalyticsTableColumn> | null = null;
  public get tableColumns(): Array<AnalyticsTableColumn> {
    return this._tableColumns;
  }
  public set tableColumns(v: Array<AnalyticsTableColumn>) {
    this._tableColumns = v;
    this._tableColumnsByKey = null;
  }

  protected setTableColumnsWithIndex(
    columns: Array<AnalyticsTableColumn>,
    columnsByKey: Map<string, AnalyticsTableColumn>,
  ): void {
    this._tableColumns = columns;
    this._tableColumnsByKey = columnsByKey;
  }

  public setColumnValue(
    columnName: string,
    value: JSONValue | Array<CommonModel>,
  ): void {
    const column: AnalyticsTableColumn | null = this.getTableColumn(columnName);

    if (column) {
      if (
        column.type === TableColumnType.ObjectID &&
        (typeof value === "string" || typeof value === "object")
      ) {
        value = new ObjectID(value as string | JSONObject);
      }

      if (
        (column.type === TableColumnType.Date ||
          column.type === TableColumnType.DateTime64) &&
        typeof value === "string"
      ) {
        value = OneUptimeDate.fromString(value);
      }

      if (column.type === TableColumnType.JSON && typeof value === "string") {
        try {
          value = JSONFunctions.parse(value);
        } catch {
          value = {};
        }
      }

      if (
        column.type === TableColumnType.JSONArray &&
        typeof value === "string"
      ) {
        try {
          value = JSONFunctions.parseJSONArray(value);

          if (!Array.isArray(value)) {
            throw new BadDataException("Not an array");
          }
        } catch {
          value = [];
        }
      }

      if (column.type === TableColumnType.Number && typeof value === "string") {
        value = parseInt(value);
      }

      // decimal
      if (
        column.type === TableColumnType.Decimal &&
        typeof value === "string"
      ) {
        value = parseFloat(value);
      }

      // long number
      if (
        column.type === TableColumnType.LongNumber &&
        typeof value === "string"
      ) {
        value = parseInt(value);
      }

      return (this.data[columnName] = value as any);
    }
    throw new BadDataException("Column " + columnName + " does not exist");
  }

  public constructor(data: { tableColumns: Array<AnalyticsTableColumn> }) {
    this.tableColumns = data.tableColumns;
  }

  public getColumnValue<T extends RecordValue>(
    columnName: string,
  ): T | undefined {
    if (this.getTableColumn(columnName)) {
      return this.data[columnName] as T;
    }

    return undefined;
  }

  public getTableColumn(name: string): AnalyticsTableColumn | null {
    if (!this._tableColumnsByKey) {
      const map: Map<string, AnalyticsTableColumn> = new Map<
        string,
        AnalyticsTableColumn
      >();

      for (const col of this._tableColumns) {
        if (!map.has(col.key)) {
          map.set(col.key, col);
        }
      }

      this._tableColumnsByKey = map;
    }

    return this._tableColumnsByKey.get(name) || null;
  }

  public getTableColumns(): Array<AnalyticsTableColumn> {
    return this.tableColumns;
  }

  protected static instantiateModel<T extends CommonModel>(modelType: {
    new (): T;
  }): T {
    if (
      modelType.length === 0 &&
      (modelType.prototype as { [key: symbol]: unknown })[
        CommonModel.FAST_CLONE_SYMBOL
      ] === true
    ) {
      let template: CommonModel | null | undefined =
        fastTemplateCache.get(modelType);

      if (template === undefined) {
        const candidate: T = new modelType();
        const ownKeys: Array<string> = Object.keys(candidate);
        const isSafeToClone: boolean = ownKeys.every((key: string): boolean => {
          return FAST_CLONE_ALLOWED_KEYS.has(key);
        });

        if (isSafeToClone) {
          // Ensure the column lookup map is prebuilt on the shared template.
          if (!candidate._tableColumnsByKey) {
            candidate.getTableColumn("_id");
          }

          template = candidate;
        } else {
          template = null;
        }

        fastTemplateCache.set(modelType, template);
      }

      if (template) {
        const instance: T = Object.create(modelType.prototype) as T;
        Object.assign(instance, template);
        instance.data = {};
        return instance;
      }
    }

    return new modelType();
  }

  public static fromJSON<T extends CommonModel>(
    json: JSONObject | JSONArray | CommonModel | Array<CommonModel>,
    type: { new (): T },
  ): T | Array<T> {
    if (Array.isArray(json)) {
      const arr: Array<T> = [];

      for (const item of json) {
        if (item instanceof CommonModel) {
          arr.push(item as T);
          continue;
        }

        arr.push(CommonModel.instantiateModel(type).fromJSON(item) as T);
      }

      return arr;
    }

    if (json instanceof CommonModel) {
      return json as T;
    }

    return CommonModel.instantiateModel(type).fromJSON(json) as T;
  }

  /*
   * JSON.stringify calls a value's toJSON with the value's key, so a value
   * that holds a model class (a table's modelType, a form's props) calls this
   * with a key and no model type. The class turns into its name rather than
   * throwing: Jest's workers send a failed assertion's values to the parent
   * as JSON, and a throw here reported "Test suite failed to run" in place of
   * the assertion's diff (#13483). A call with a model and its type is
   * unchanged.
   */
  public static toJSON(key: string): string;
  public static toJSON<T extends CommonModel>(
    model: T,
    modelType: { new (): T },
  ): JSONObject;
  public static toJSON<T extends CommonModel>(
    model: T | string,
    modelType?: { new (): T },
  ): JSONObject | string {
    if (typeof model === "string" && modelType === undefined) {
      return this.name;
    }

    return (model as T).toJSON();
  }

  public fromJSON(json: JSONObject): CommonModel {
    for (const key in json) {
      this.setColumnValue(key, json[key]);
    }

    return this;
  }

  public toJSON(): JSONObject {
    const json: JSONObject = {};

    for (const column of this._tableColumns) {
      const recordValue: RecordValue | undefined = this.data[column.key] as
        | RecordValue
        | undefined;

      if (recordValue instanceof CommonModel) {
        json[column.key] = recordValue.toJSON();
        continue;
      }

      json[column.key] = recordValue;
    }

    return JSONFunctions.serialize(json);
  }

  public static fromJSONArray<TBaseModel extends CommonModel>(
    jsonArray: Array<JSONObject | CommonModel>,
    modelType: { new (): CommonModel },
  ): Array<TBaseModel> {
    const models: Array<CommonModel> = [];

    for (const json of jsonArray) {
      if (json instanceof CommonModel) {
        models.push(json);
        continue;
      }

      const model: CommonModel = CommonModel.instantiateModel(modelType);
      model.fromJSON(json);
      models.push(model);
    }

    return models as Array<TBaseModel>;
  }

  public static toJSONArray(
    models: Array<CommonModel>,
    modelType: { new (): CommonModel },
  ): Array<JSONObject> {
    const json: Array<JSONObject> = [];

    models.forEach((model: CommonModel) => {
      json.push(this.toJSON(model, modelType));
    });

    return json;
  }
}
