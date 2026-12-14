import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import ColumnBillingAccessControl from "../../BaseDatabase/ColumnBillingAccessControl";
import getCanonicalModelInstance from "../CanonicalModelInstance";
import Dictionary from "../../Dictionary";
import { MetadataStore, createMetadataDecorator } from "../MetadataStore";
import { ReflectionMetadataType } from "../../Reflection";

const accessControlSymbol: symbol = Symbol("ColumnBillingAccessControl");

export default (
  accessControl: ColumnBillingAccessControl,
): ReflectionMetadataType => {
  return createMetadataDecorator(accessControlSymbol, accessControl);
};

type GetColumnBillingAccessControlFunction = (
  target: BaseModel,
  propertyKey: string,
) => ColumnBillingAccessControl;

export const getColumnBillingAccessControl: GetColumnBillingAccessControlFunction =
  (target: BaseModel, propertyKey: string): ColumnBillingAccessControl => {
    return MetadataStore.getMetadata(
      accessControlSymbol,
      target,
      propertyKey,
    ) as ColumnBillingAccessControl;
  };

type GetColumnBillingAccessControlForAllColumnsFunction = <T extends BaseModel>(
  target: T,
) => Dictionary<ColumnBillingAccessControl>;

/*
 * Per-class cache, keyed on the constructor and built from a canonical
 * instance of that class rather than from whichever instance asked first, so
 * a caller that has deleted a column off its own instance cannot define what
 * the class reports for the rest of the process. See
 * CanonicalModelInstance.ts for the bug this prevents. Callers must treat the
 * returned dictionary as read-only.
 */
const billingAccessControlCache: WeakMap<
  { new (): BaseModel },
  Dictionary<ColumnBillingAccessControl>
> = new WeakMap();

export const getColumnBillingAccessControlForAllColumns: GetColumnBillingAccessControlForAllColumnsFunction =
  <T extends BaseModel>(target: T): Dictionary<ColumnBillingAccessControl> => {
    const modelClass: { new (): BaseModel } = target.constructor as {
      new (): BaseModel;
    };
    let cached: Dictionary<ColumnBillingAccessControl> | undefined =
      billingAccessControlCache.get(modelClass);

    if (!cached) {
      const canonical: T | null = getCanonicalModelInstance(target);
      const metadataSource: T = canonical || target;
      const dictonary: Dictionary<ColumnBillingAccessControl> = {};
      const keys: Array<string> = Object.keys(metadataSource);

      for (const key of keys) {
        const accessControl: ColumnBillingAccessControl | undefined =
          MetadataStore.getMetadata(
            accessControlSymbol,
            metadataSource,
            key,
          ) as ColumnBillingAccessControl | undefined;
        if (accessControl) {
          dictonary[key] = accessControl;
        }
      }

      cached = dictonary;
      /*
       * No canonical instance (see CanonicalModelInstance): answer from the
       * instance we were handed, but do NOT cache it for the class - that
       * instance may be a mutilated one, and a cached answer outlives it.
       */
      if (canonical) {
        billingAccessControlCache.set(modelClass, cached);
      }
    }

    return cached;
  };
