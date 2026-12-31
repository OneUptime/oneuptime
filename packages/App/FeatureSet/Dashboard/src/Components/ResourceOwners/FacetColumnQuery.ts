import { FilterOperator } from "./FilterChipDropdownTypes";
import { ResourceFacet } from "./ResourceFacet";
import { buildFacetDateRangeQuery } from "./FacetDateRange";
import FilterGroups, {
  FILTER_GROUPS_QUERY_KEY,
} from "Common/Types/BaseDatabase/FilterGroups";
import Includes from "Common/Types/BaseDatabase/Includes";
import IncludesNoneOrNull from "Common/Types/BaseDatabase/IncludesNoneOrNull";
import IsNull from "Common/Types/BaseDatabase/IsNull";
import LinkedTo, {
  LINKED_TO_QUERY_KEY,
} from "Common/Types/BaseDatabase/LinkedTo";
import NotEqualOrNull from "Common/Types/BaseDatabase/NotEqualOrNull";
import NotNull from "Common/Types/BaseDatabase/NotNull";
import ObjectID from "Common/Types/ObjectID";

/*
 * What one chip writes into the outgoing query.
 *
 * Lifted out of useResourceOwners' merge loop so the two rules that are easy
 * to get wrong and impossible to see going wrong can be pinned in tests:
 *
 *  - two chips over the same query field must not silently replace each other
 *    (a facet says so with `mergeQueryValue`), and
 *
 *  - "is empty" writes IsNull *at the field* — which is wrong for a chip over
 *    one key inside a JSON column, so those chips opt out with
 *    `handlesValuelessOperators` and build the predicate themselves.
 *
 * Both failures look identical from the outside: a chip lit over a list it is
 * not filtering.
 *
 * IS NOT KEEPS EMPTY VALUES (#10581). "Template is not X" is every monitor
 * not linked to X - the ones linked to another template AND the ones linked
 * to none. NotEqual (`<>`) and IncludesNone (`NOT IN`) are not true of an
 * empty column, so written with them the chip dropped every monitor with no
 * template, and every incident with no severity under "Severity is not
 * Critical". "Is not" writes NotEqualOrNull and IncludesNoneOrNull, which
 * keep the empty rows, as the Owner chip's "is not" and "does not contain"
 * always have; "is not empty" is there for anyone who wants only the rows
 * that have a value. On a column that is never empty the two read the same.
 */

/**
 * Default query value for a facet that supplies no `toQueryValue`. Handles
 * is / is_not / is_empty / is_not_empty for raw-string fields.
 */
export type DefaultFacetQueryValueFunction = (
  values: Array<string>,
  operator: FilterOperator,
  isMulti: boolean,
) => unknown;

export const defaultFacetQueryValue: DefaultFacetQueryValueFunction = (
  values: Array<string>,
  operator: FilterOperator,
  isMulti: boolean,
): unknown => {
  if (operator === "is_empty") {
    return new IsNull();
  }
  if (operator === "is_not_empty") {
    return new NotNull();
  }
  /*
   * Operators that compare against something the user typed have no typed
   * value here — these values are option ids. Only a hand-edited URL can pair
   * the two, and sanitizeFacetSelectionState clamps that before it reaches
   * here; refusing it again is what keeps "cannot express this" from becoming
   * a filter on a string that happens to parse.
   */
  if (
    operator === "before" ||
    operator === "after" ||
    operator === "between" ||
    operator === "contains" ||
    operator === "not_contains" ||
    operator === "starts_with" ||
    operator === "ends_with" ||
    operator === "greater_than" ||
    operator === "greater_than_or_equal" ||
    operator === "less_than" ||
    operator === "less_than_or_equal"
  ) {
    return undefined;
  }
  if (values.length === 0) {
    return undefined;
  }
  if (isMulti) {
    return operator === "is_not"
      ? new IncludesNoneOrNull(values)
      : new Includes(values);
  }
  return operator === "is_not" ? new NotEqualOrNull(values[0]!) : values[0];
};

/**
 * Helper for facets whose values are ObjectIDs (entity references like
 * Status, Severity, State, Monitor). Wraps each value in ObjectID and
 * picks the right operator wrapper.
 */
export const buildEntityFacetQuery: (
  values: Array<string>,
  operator: FilterOperator,
  isMulti: boolean,
) => unknown = (
  values: Array<string>,
  operator: FilterOperator,
  isMulti: boolean,
): unknown => {
  if (operator === "is_empty") {
    return new IsNull();
  }
  if (operator === "is_not_empty") {
    return new NotNull();
  }
  if (values.length === 0) {
    return undefined;
  }
  const ids: Array<ObjectID> = values.map((v: string) => {
    return new ObjectID(v);
  });
  if (isMulti) {
    return operator === "is_not"
      ? new IncludesNoneOrNull(ids)
      : new Includes(ids);
  }
  // NotEqualOrNull only accepts string/number/Date — wrap ObjectID's string form.
  return operator === "is_not" ? new NotEqualOrNull(values[0]!) : ids[0]!;
};

/**
 * Helper for facets whose values are plain strings (enum-like fields:
 * MonitorType, otelCollectorStatus, OS, Architecture). Defaults to
 * multi-select semantics; pass `false` for single-select fields.
 */
export const buildEnumFacetQuery: (
  values: Array<string>,
  operator: FilterOperator,
  isMulti?: boolean,
) => unknown = (
  values: Array<string>,
  operator: FilterOperator,
  isMulti: boolean = true,
): unknown => {
  return defaultFacetQueryValue(values, operator, isMulti);
};

/**
 * Helper for boolean facets. Maps string "true"/"false" → real booleans
 * with optional NotEqual for the "is_not" operator. Empty operators
 * aren't meaningful here (booleans aren't nullable in our schema).
 */
export const buildBooleanFacetQuery: (
  values: Array<string>,
  operator: FilterOperator,
) => unknown = (values: Array<string>, operator: FilterOperator): unknown => {
  if (operator === "is_empty") {
    return new IsNull();
  }
  if (operator === "is_not_empty") {
    return new NotNull();
  }
  if (values.length === 0) {
    return undefined;
  }
  const asBool: boolean = values[0] === "true";
  /*
   * NotEqualOrNull<CompareType> can't take boolean; coerce to a string the
   * ORM compares against. The Includes/equality path keeps the real bool.
   * "Is not true" keeps a row whose flag was never set, as every "is not"
   * keeps an empty value (IS NOT KEEPS EMPTY VALUES, above).
   */
  return operator === "is_not" ? new NotEqualOrNull(String(asBool)) : asBool;
};

export interface FacetColumnQuery {
  /** The query key this chip writes. */
  field: string;
  /** The value to assign there, already merged with anything present. */
  value: unknown;
}

export type BuildFacetColumnQueryFunction = (data: {
  facet: ResourceFacet;
  operator: FilterOperator;
  values: Array<string>;
  /**
   * Whatever an earlier facet already wrote at this field, or `undefined` when
   * nothing has.
   */
  existingValue: unknown;
}) => FacetColumnQuery | null;

/**
 * `null` means "this chip constrains nothing" — an empty selection, a
 * half-entered range, a value the operator cannot use. The caller leaves the
 * field out of the request entirely, which is a different statement from
 * writing the key with an undefined value.
 */
export const buildFacetColumnQuery: BuildFacetColumnQueryFunction = (data: {
  facet: ResourceFacet;
  operator: FilterOperator;
  values: Array<string>;
  existingValue: unknown;
}): FacetColumnQuery | null => {
  const { facet, operator } = data;
  const values: Array<string> = data.values || [];
  const field: string = facet.queryField || facet.key;

  const isValueless: boolean =
    operator === "is_empty" || operator === "is_not_empty";

  /*
   * A facet over several relations at once (the "Affected Resources"
   * chip) writes one LinkedTo under "linkedTo", which the server answers
   * in the list's own query (#11073). It takes picks, so "is empty" and
   * "is not empty" ask nothing of it.
   */
  if (facet.toLinkedTo) {
    if (isValueless || values.length === 0) {
      return null;
    }

    const linkedTo: LinkedTo | null = facet.toLinkedTo(values, operator);

    return linkedTo ? { field: LINKED_TO_QUERY_KEY, value: linkedTo } : null;
  }

  /*
   * A facet whose values each stand for a condition on several of the
   * record's own columns (a database's engine-metrics status) writes one
   * FilterGroups under "filterGroups", which the server answers in the
   * list's own query (#11211). It too takes picks.
   */
  if (facet.toFilterGroups) {
    if (isValueless || values.length === 0) {
      return null;
    }

    const filterGroups: FilterGroups | null = facet.toFilterGroups(
      values,
      operator,
    );

    return filterGroups
      ? { field: FILTER_GROUPS_QUERY_KEY, value: filterGroups }
      : null;
  }

  if (isValueless && !facet.handlesValuelessOperators) {
    return {
      field: facet.emptinessQueryField || field,
      value: operator === "is_empty" ? new IsNull() : new NotNull(),
    };
  }

  if (values.length === 0 && !isValueless) {
    return null;
  }

  const value: unknown = facet.toQueryValue
    ? facet.toQueryValue(values, operator)
    : facet.type === "dateRange"
      ? buildFacetDateRangeQuery(values, operator)
      : defaultFacetQueryValue(values, operator, Boolean(facet.isMultiSelect));

  if (value === undefined) {
    return null;
  }

  return {
    field: field,
    value:
      facet.mergeQueryValue && data.existingValue !== undefined
        ? facet.mergeQueryValue(data.existingValue, value)
        : value,
  };
};
