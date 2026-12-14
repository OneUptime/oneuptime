import GenericObject from "../GenericObject";
import { ReflectionMetadataType } from "../Reflection";

type MetadataKey = symbol | string;
type PropertyKey = string | symbol | undefined;

/*
 * Zero-dependency ES6 WeakMap metadata store replacing `reflect-metadata`.
 *
 * Structure: target (object/function) -> propertyKey -> metadataKey -> value.
 * Lookup walks the prototype chain with Object.getPrototypeOf so subclasses
 * inherit column metadata declared on BaseModel / DatabaseBaseModel, matching
 * Reflect.getMetadata semantics without mutating globalThis.Reflect.
 */
const metadataStore: WeakMap<
  object,
  Map<PropertyKey, Map<MetadataKey, unknown>>
> = new WeakMap();

export function defineMetadata(
  metadataKey: MetadataKey,
  metadataValue: unknown,
  target: object,
  propertyKey?: string | symbol,
): void {
  let targetMetadata: Map<PropertyKey, Map<MetadataKey, unknown>> | undefined =
    metadataStore.get(target);

  if (!targetMetadata) {
    targetMetadata = new Map();
    metadataStore.set(target, targetMetadata);
  }

  let propertyMetadata: Map<MetadataKey, unknown> | undefined =
    targetMetadata.get(propertyKey);

  if (!propertyMetadata) {
    propertyMetadata = new Map();
    targetMetadata.set(propertyKey, propertyMetadata);
  }

  propertyMetadata.set(metadataKey, metadataValue);
}

export function getMetadata(
  metadataKey: MetadataKey,
  target: unknown,
  propertyKey?: string | symbol,
): unknown {
  if (
    target === null ||
    target === undefined ||
    (typeof target !== "object" && typeof target !== "function")
  ) {
    return undefined;
  }

  let current: object | null = target as object;

  while (current !== null) {
    const propertyMetadata: Map<MetadataKey, unknown> | undefined =
      metadataStore.get(current)?.get(propertyKey);

    if (propertyMetadata && propertyMetadata.has(metadataKey)) {
      return propertyMetadata.get(metadataKey);
    }

    current = Object.getPrototypeOf(current) as object | null;
  }

  return undefined;
}

export function createMetadataDecorator(
  metadataKey: MetadataKey,
  metadataValue: unknown,
): ReflectionMetadataType {
  return ((target: GenericObject, propertyKey?: string | symbol): void => {
    defineMetadata(metadataKey, metadataValue, target, propertyKey);
  }) as ReflectionMetadataType;
}
