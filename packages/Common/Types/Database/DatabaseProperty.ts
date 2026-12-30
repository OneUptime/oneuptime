import NotImplementedException from "../Exception/NotImplementedException";
import { JSONArray, JSONObject } from "../JSON";
import SerializableObject from "../SerializableObject";
import { isEncryptedValue } from "./EncryptedValue";

export default class DatabaseProperty extends SerializableObject {
  public constructor() {
    super();
  }

  protected static fromDatabase(
    _value: string | number | JSONObject | JSONArray,
  ): DatabaseProperty | Array<DatabaseProperty> | null {
    throw new NotImplementedException();
  }

  protected static toDatabase(
    _value: DatabaseProperty | Array<DatabaseProperty>,
  ): string | number | JSONObject | JSONArray | null {
    throw new NotImplementedException();
  }

  protected static _fromDatabase(
    value: string | number | JSONObject | JSONArray,
  ): DatabaseProperty | Array<DatabaseProperty> | null {
    return this.fromDatabase(value);
  }

  protected static _toDatabase(
    value: DatabaseProperty,
  ): string | number | JSONObject | JSONArray | null {
    if (value && (value as any)._type === "raw") {
      return value as any;
    }

    return this.toDatabase(value);
  }

  public static isEncrypted(value: unknown): boolean {
    return isEncryptedValue(value);
  }
}
