import { GlobalObject } from "../Types/Object";

export default class ObjectUtil {
  // Whether there is nothing in it: no keys, or no object at all.
  public static isEmpty(object: GlobalObject | null | undefined): boolean {
    return !object || Object.keys(object).length === 0;
  }
}
