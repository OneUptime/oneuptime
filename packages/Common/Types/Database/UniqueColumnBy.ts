import BaseModel from "../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Dictionary from "../Dictionary";
import { createMetadataDecorator, getMetadata } from "./MetadataStore";
import { ReflectionMetadataType } from "../Reflection";

const uniqueColumnBy: symbol = Symbol("UniqueColumnBy");

export default (columnName: string | Array<string>): ReflectionMetadataType => {
  return createMetadataDecorator(uniqueColumnBy, columnName);
};

type GetUniqueColumnByFunction = <T extends BaseModel>(
  target: T,
  propertyKey: string,
) => string;

export const getUniqueColumnBy: GetUniqueColumnByFunction = <
  T extends BaseModel,
>(
  target: T,
  propertyKey: string,
): string => {
  return getMetadata(uniqueColumnBy, target, propertyKey) as string;
};

type GetUniqueColumnsByFunction = <T extends BaseModel>(
  target: T,
) => Dictionary<string>;

export const getUniqueColumnsBy: GetUniqueColumnsByFunction = <
  T extends BaseModel,
>(
  target: T,
): Dictionary<string> => {
  const dictonary: Dictionary<string> = {};
  const keys: Array<string> = Object.keys(target);

  for (const key of keys) {
    if (getMetadata(uniqueColumnBy, target, key)) {
      dictonary[key] = getMetadata(
        uniqueColumnBy,
        target,
        key,
      ) as string;
    }
  }

  return dictonary;
};
