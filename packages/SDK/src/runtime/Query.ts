/*
 * What a list, a count and a read ask for - which records (Query), which of
 * their fields (Select), in what order (Sort) - typed by the model's own
 * interface and its column and relation names, as the generated models
 * declare them. A filter is written as the wire writes it (Common's
 * Types/BaseDatabase query operators: {"_type": "GreaterThan", "value": ...});
 * the client writes its values in the wire's form for the column (Records.ts).
 */

// Comparisons of a field with one value.
export type ComparisonFilterType =
  | "EqualTo"
  | "NotEqual"
  | "EqualToOrNull"
  | "NotEqualOrNull"
  | "GreaterThan"
  | "GreaterThanOrEqual"
  | "GreaterThanOrNull"
  | "LessThan"
  | "LessThanOrEqual"
  | "LessThanOrNull";

export interface ComparisonFilter<V> {
  readonly _type: ComparisonFilterType;
  readonly value: V;
}

// Between two values, both included - or the end left out (includesEnd: false).
export interface InBetweenFilter<V> {
  readonly _type: "InBetween";
  readonly startValue: V;
  readonly endValue: V;
  readonly includesEnd?: false;
}

export interface NullFilter {
  readonly _type: "IsNull" | "NotNull";
  readonly value: null;
}

// Text that holds, starts with, ends with or does not hold the value.
export interface TextFilter {
  readonly _type: "Search" | "StartsWith" | "EndsWith" | "NotContains";
  readonly value: string;
}

// The text searched for in any of the fields named.
export interface MultiSearchFilter {
  readonly _type: "MultiSearch";
  readonly value: string;
  readonly fields: ReadonlyArray<string>;
}

// Patterns with * and ? the field matches (Wildcard), or matches none of (NotWildcard).
export interface PatternFilter {
  readonly _type: "Wildcard" | "NotWildcard";
  readonly value: ReadonlyArray<string>;
}

/*
 * One of the values (Includes), each of them (IncludesAll: a list field),
 * none of them (IncludesNone), or none of them or nothing at all
 * (IncludesNoneOrNull).
 */
export interface ListFilter<V> {
  readonly _type:
    | "Includes"
    | "IncludesAll"
    | "IncludesNone"
    | "IncludesNoneOrNull";
  readonly value: ReadonlyArray<V>;
}

// Each value of at least one of the groups.
export interface GroupsFilter<V> {
  readonly _type: "IncludesAnyOfGroups";
  readonly value: ReadonlyArray<ReadonlyArray<V>>;
}

/*
 * The field is on the project's watchlist of this name (OnWatchlist), or on
 * none by it (NotOnWatchlist). The server reads the list when it runs the
 * query; only security events take it.
 */
export interface WatchlistFilter {
  readonly _type: "OnWatchlist" | "NotOnWatchlist";
  readonly value: string;
}

// What a field of type `V` may be asked to be: a value, null, or a filter.
export type FieldFilter<V> =
  | V
  | null
  | ComparisonFilter<V>
  | InBetweenFilter<V>
  | NullFilter
  | ListFilter<V>
  | GroupsFilter<V>
  | (V extends string
      ? TextFilter | MultiSearchFilter | PatternFilter | WatchlistFilter
      : never);

// Owned by one of the people and teams named, by none of them, by anyone, or by nobody.
export type OwnedByMatch = "AnyOf" | "NoneOf" | "AnyOwner" | "NoOwner";

// One of the groups or records named (AnyOf), or none of them (NoneOf).
export type GroupMatch = "AnyOf" | "NoneOf";

/*
 * The records some people or teams own (Common's OwnedBy), under a query's
 * `owners`. `me` and `myTeams` name the person asking and their teams, so
 * they take a signed-in person's request, not an API key's.
 */
export interface OwnedByFilter {
  readonly _type: "OwnedBy";
  readonly match: OwnedByMatch;
  readonly userIds: ReadonlyArray<string>;
  readonly teamIds: ReadonlyArray<string>;
  readonly me?: true;
  readonly myTeams?: true;
}

/*
 * The records linked to some records through any of several relations
 * (Common's LinkedTo), under a query's `linkedTo`: an incident's
 * `{ monitors: [monitorId], services: [serviceId] }`.
 */
export interface LinkedToFilter<TRelation extends string> {
  readonly _type: "LinkedTo";
  readonly match: GroupMatch;
  readonly relations: { readonly [K in TRelation]?: ReadonlyArray<string> };
}

/*
 * The records one of several filters of their own columns matches (Common's
 * FilterGroups), under a query's `filterGroups`: each group's conditions
 * all hold, and one group matches (AnyOf) or none does (NoneOf).
 */
export interface FilterGroupsFilter<TGroup> {
  readonly _type: "FilterGroups";
  readonly match: GroupMatch;
  readonly groups: ReadonlyArray<TGroup>;
}

// The `_type` of every filter above: an object with one of these is a filter, not a value.
export const FILTER_TYPES: ReadonlySet<string> = new Set<string>([
  "EqualTo",
  "NotEqual",
  "EqualToOrNull",
  "NotEqualOrNull",
  "GreaterThan",
  "GreaterThanOrEqual",
  "GreaterThanOrNull",
  "LessThan",
  "LessThanOrEqual",
  "LessThanOrNull",
  "InBetween",
  "IsNull",
  "NotNull",
  "Search",
  "StartsWith",
  "EndsWith",
  "NotContains",
  "MultiSearch",
  "Wildcard",
  "NotWildcard",
  "Includes",
  "IncludesAll",
  "IncludesNone",
  "IncludesNoneOrNull",
  "IncludesAnyOfGroups",
  "OnWatchlist",
  "NotOnWatchlist",
]);

/*
 * The filters whose value is text the server matches - a search, a pattern,
 * a watchlist's name - never one of the column's values, so it is sent as
 * it is.
 */
export const TEXT_FILTER_TYPES: ReadonlySet<string> = new Set<string>([
  "Search",
  "StartsWith",
  "EndsWith",
  "NotContains",
  "MultiSearch",
  "Wildcard",
  "NotWildcard",
  "OnWatchlist",
  "NotOnWatchlist",
]);

// The key of a query's FilterGroups (Common's FILTER_GROUPS_QUERY_KEY).
export const FILTER_GROUPS_QUERY_KEY: string = "filterGroups";

// Each column a value or a filter of its type.
export type ColumnQuery<TRecord, TColumn extends keyof TRecord> = {
  readonly [K in TColumn]?: FieldFilter<NonNullable<TRecord[K]>>;
};

// The filters of a Postgres model's records that span columns and relations.
export interface QueryOperators<
  TRecord,
  TColumn extends keyof TRecord,
  TRelation extends string,
> {
  readonly owners?: OwnedByFilter;
  readonly linkedTo?: LinkedToFilter<TRelation>;
  readonly filterGroups?: FilterGroupsFilter<ColumnQuery<TRecord, TColumn>>;
}

/*
 * The records asked for: each column a value or a filter of its type, each
 * relation a filter of the related records' ids (a label, say:
 * `labels: Filter.includes([labelId])`), and for a Postgres model (one with
 * relations) its owners, its links and groups of filters.
 */
export type Query<
  TRecord,
  TColumn extends keyof TRecord,
  TRelation extends keyof TRecord = never,
> = ColumnQuery<TRecord, TColumn> & {
  readonly [K in TRelation]?: FieldFilter<string>;
} & ([TRelation] extends [never]
    ? unknown
    : QueryOperators<TRecord, TColumn, TRelation & string>);

// The record a relation's field holds: the element of a list, or the record itself.
export type RelatedRecord<V> =
  NonNullable<V> extends ReadonlyArray<infer E> ? E : NonNullable<V>;

// The fields of a related record to read, its own relations' fields too.
export type RelatedSelect<T> = {
  readonly [K in keyof T]?: true | RelatedSelect<RelatedRecord<T[K]>>;
};

/*
 * The fields to read: each column `true`, each relation `true` or the
 * related record's fields (`currentIncidentState: { name: true }`).
 */
export type Select<
  TRecord,
  TColumn extends keyof TRecord,
  TRelation extends keyof TRecord = never,
> = {
  readonly [K in TColumn]?: true;
} & {
  readonly [K in TRelation]?: true | RelatedSelect<RelatedRecord<TRecord[K]>>;
};

export type SortOrder = "ASC" | "DESC";

export type Sort<TColumn extends string> = {
  readonly [K in TColumn]?: SortOrder;
};

export type GroupBy<TColumn extends string> = {
  readonly [K in TColumn]?: true;
};

// The filters, by name: `Filter.greaterThan(new Date("2026-01-01"))`.
export const Filter: {
  equalTo<V>(value: V): ComparisonFilter<V>;
  notEqual<V>(value: V): ComparisonFilter<V>;
  equalToOrNull<V>(value: V): ComparisonFilter<V>;
  notEqualOrNull<V>(value: V): ComparisonFilter<V>;
  greaterThan<V>(value: V): ComparisonFilter<V>;
  greaterThanOrEqual<V>(value: V): ComparisonFilter<V>;
  greaterThanOrNull<V>(value: V): ComparisonFilter<V>;
  lessThan<V>(value: V): ComparisonFilter<V>;
  lessThanOrEqual<V>(value: V): ComparisonFilter<V>;
  lessThanOrNull<V>(value: V): ComparisonFilter<V>;
  inBetween<V>(
    startValue: V,
    endValue: V,
    options?: { readonly includesEnd?: boolean },
  ): InBetweenFilter<V>;
  isNull(): NullFilter;
  notNull(): NullFilter;
  search(value: string): TextFilter;
  startsWith(value: string): TextFilter;
  endsWith(value: string): TextFilter;
  notContains(value: string): TextFilter;
  multiSearch(value: string, fields: ReadonlyArray<string>): MultiSearchFilter;
  wildcard(patterns: ReadonlyArray<string>): PatternFilter;
  notWildcard(patterns: ReadonlyArray<string>): PatternFilter;
  includes<V>(values: ReadonlyArray<V>): ListFilter<V>;
  includesAll<V>(values: ReadonlyArray<V>): ListFilter<V>;
  includesNone<V>(values: ReadonlyArray<V>): ListFilter<V>;
  includesNoneOrNull<V>(values: ReadonlyArray<V>): ListFilter<V>;
  includesAnyOfGroups<V>(
    groups: ReadonlyArray<ReadonlyArray<V>>,
  ): GroupsFilter<V>;
  onWatchlist(name: string): WatchlistFilter;
  notOnWatchlist(name: string): WatchlistFilter;
  ownedBy(owners: {
    readonly userIds?: ReadonlyArray<string>;
    readonly teamIds?: ReadonlyArray<string>;
    readonly me?: boolean;
    readonly myTeams?: boolean;
    readonly match?: OwnedByMatch;
  }): OwnedByFilter;
  linkedTo<TRelation extends string>(
    relations: { readonly [K in TRelation]?: ReadonlyArray<string> },
    options?: { readonly match?: GroupMatch },
  ): LinkedToFilter<TRelation>;
  filterGroups<TGroup>(
    groups: ReadonlyArray<TGroup>,
    options?: { readonly match?: GroupMatch },
  ): FilterGroupsFilter<TGroup>;
} = {
  equalTo: <V>(value: V): ComparisonFilter<V> => {
    return { _type: "EqualTo", value: value };
  },
  notEqual: <V>(value: V): ComparisonFilter<V> => {
    return { _type: "NotEqual", value: value };
  },
  equalToOrNull: <V>(value: V): ComparisonFilter<V> => {
    return { _type: "EqualToOrNull", value: value };
  },
  notEqualOrNull: <V>(value: V): ComparisonFilter<V> => {
    return { _type: "NotEqualOrNull", value: value };
  },
  greaterThan: <V>(value: V): ComparisonFilter<V> => {
    return { _type: "GreaterThan", value: value };
  },
  greaterThanOrEqual: <V>(value: V): ComparisonFilter<V> => {
    return { _type: "GreaterThanOrEqual", value: value };
  },
  greaterThanOrNull: <V>(value: V): ComparisonFilter<V> => {
    return { _type: "GreaterThanOrNull", value: value };
  },
  lessThan: <V>(value: V): ComparisonFilter<V> => {
    return { _type: "LessThan", value: value };
  },
  lessThanOrEqual: <V>(value: V): ComparisonFilter<V> => {
    return { _type: "LessThanOrEqual", value: value };
  },
  lessThanOrNull: <V>(value: V): ComparisonFilter<V> => {
    return { _type: "LessThanOrNull", value: value };
  },
  inBetween: <V>(
    startValue: V,
    endValue: V,
    options?: { readonly includesEnd?: boolean },
  ): InBetweenFilter<V> => {
    // The wire says includesEnd only when the end is left out, as Common's InBetween writes it.
    return options?.includesEnd === false
      ? {
          _type: "InBetween",
          startValue: startValue,
          endValue: endValue,
          includesEnd: false,
        }
      : { _type: "InBetween", startValue: startValue, endValue: endValue };
  },
  isNull: (): NullFilter => {
    return { _type: "IsNull", value: null };
  },
  notNull: (): NullFilter => {
    return { _type: "NotNull", value: null };
  },
  search: (value: string): TextFilter => {
    return { _type: "Search", value: value };
  },
  startsWith: (value: string): TextFilter => {
    return { _type: "StartsWith", value: value };
  },
  endsWith: (value: string): TextFilter => {
    return { _type: "EndsWith", value: value };
  },
  notContains: (value: string): TextFilter => {
    return { _type: "NotContains", value: value };
  },
  multiSearch: (
    value: string,
    fields: ReadonlyArray<string>,
  ): MultiSearchFilter => {
    return { _type: "MultiSearch", value: value, fields: fields };
  },
  wildcard: (patterns: ReadonlyArray<string>): PatternFilter => {
    return { _type: "Wildcard", value: patterns };
  },
  notWildcard: (patterns: ReadonlyArray<string>): PatternFilter => {
    return { _type: "NotWildcard", value: patterns };
  },
  includes: <V>(values: ReadonlyArray<V>): ListFilter<V> => {
    return { _type: "Includes", value: values };
  },
  includesAll: <V>(values: ReadonlyArray<V>): ListFilter<V> => {
    return { _type: "IncludesAll", value: values };
  },
  includesNone: <V>(values: ReadonlyArray<V>): ListFilter<V> => {
    return { _type: "IncludesNone", value: values };
  },
  includesNoneOrNull: <V>(values: ReadonlyArray<V>): ListFilter<V> => {
    return { _type: "IncludesNoneOrNull", value: values };
  },
  includesAnyOfGroups: <V>(
    groups: ReadonlyArray<ReadonlyArray<V>>,
  ): GroupsFilter<V> => {
    return { _type: "IncludesAnyOfGroups", value: groups };
  },
  onWatchlist: (name: string): WatchlistFilter => {
    return { _type: "OnWatchlist", value: name };
  },
  notOnWatchlist: (name: string): WatchlistFilter => {
    return { _type: "NotOnWatchlist", value: name };
  },
  ownedBy: (owners: {
    readonly userIds?: ReadonlyArray<string>;
    readonly teamIds?: ReadonlyArray<string>;
    readonly me?: boolean;
    readonly myTeams?: boolean;
    readonly match?: OwnedByMatch;
  }): OwnedByFilter => {
    // As Common's OwnedBy writes it: me and myTeams only when they are said.
    return {
      _type: "OwnedBy",
      match: owners.match || "AnyOf",
      userIds: owners.userIds || [],
      teamIds: owners.teamIds || [],
      ...(owners.me ? { me: true as const } : {}),
      ...(owners.myTeams ? { myTeams: true as const } : {}),
    };
  },
  linkedTo: <TRelation extends string>(
    relations: { readonly [K in TRelation]?: ReadonlyArray<string> },
    options?: { readonly match?: GroupMatch },
  ): LinkedToFilter<TRelation> => {
    return {
      _type: "LinkedTo",
      match: options?.match || "AnyOf",
      relations: relations,
    };
  },
  filterGroups: <TGroup>(
    groups: ReadonlyArray<TGroup>,
    options?: { readonly match?: GroupMatch },
  ): FilterGroupsFilter<TGroup> => {
    return {
      _type: "FilterGroups",
      match: options?.match || "AnyOf",
      groups: groups,
    };
  },
};
