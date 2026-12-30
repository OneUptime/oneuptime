import FilterGroups, {
  FILTER_GROUPS_QUERY_KEY,
  FilterGroup,
  FilterGroupsMatch,
} from "../../../Types/BaseDatabase/FilterGroups";
import Includes from "../../../Types/BaseDatabase/Includes";
import IncludesNone from "../../../Types/BaseDatabase/IncludesNone";
import IncludesNoneOrNull from "../../../Types/BaseDatabase/IncludesNoneOrNull";
import RecordActorType, {
  CREATED_BY_ACTOR_TYPE_COLUMN,
} from "../../../Types/Database/RecordActor";
import {
  CREATED_BY_USER_COLUMN,
  CREATED_BY_USER_ID_COLUMN,
} from "../../../Types/Database/UserAttribution";
import GenericObject from "../../../Types/GenericObject";
import ObjectID from "../../../Types/ObjectID";
import { translationKey } from "../../Utils/TranslateTemplate";
import { DropdownOption } from "../Dropdown/Dropdown";

/*
 * WHO CREATED THE RECORDS OF A LIST, AS ONE FILTER (#22020).
 *
 * A record keeps its creator in two columns: the person (createdByUserId)
 * and what created it (createdByActorType) - a person, an API key, a
 * workflow, an MCP client for a person, a server admin, or OneUptime itself.
 * Whoever looks for the monitors Ada added, or for everything a workflow
 * made, asks one question of the two. So a list has one filter for it, whose
 * choices are the project's people beside those kinds, and may hold both at
 * once ("Created By is any of: Ada Lovelace, API key").
 *
 * The filter is held under a key of its own, wherever a list holds its
 * filters: in the Filter dialog, on the page's address, in a saved view.
 * Only a read of the list says it in the record's columns
 * (withCreatedByQuery), so none of those ever hold half of a question.
 *
 * React-free, so the rule is read and tested on its own.
 */
export const CREATED_BY_FILTER_KEY: string = "createdBy";

/*
 * The kinds the filter offers beside people, as a record's line names them
 * (DetailRecordLine's getRecordActorText). Not "a person": a person is
 * picked by their name. OneUptime's words, read in the reader's language
 * though the picker's records are people, whose names are drawn as written.
 */
export const CREATED_BY_KIND_OPTIONS: ReadonlyArray<DropdownOption> = [
  { value: RecordActorType.System, label: translationKey("OneUptime") },
  { value: RecordActorType.ApiKey, label: translationKey("API key") },
  { value: RecordActorType.Workflow, label: translationKey("Workflow") },
  { value: RecordActorType.McpClient, label: translationKey("MCP client") },
  { value: RecordActorType.MasterAdmin, label: translationKey("Master Admin") },
].map((option: DropdownOption): DropdownOption => {
  return { ...option, isUserContent: false };
});

export interface CreatedByPick {
  // "is not": the records nobody and nothing picked created.
  isNot: boolean;
  // People, by their ids.
  userIds: Array<string>;
  // Kinds, as a record keeps them (RecordActorType).
  actorTypes: Array<string>;
}

/*
 * What the filter holds. A value that is a person's id is a person, and any
 * other a kind - so one no record can have, on an address someone edited,
 * finds nothing rather than everything. Null for a filter that holds
 * nothing.
 */
export const readCreatedByPick: (value: unknown) => CreatedByPick | null = (
  value: unknown,
): CreatedByPick | null => {
  const isNot: boolean =
    value instanceof IncludesNoneOrNull || value instanceof IncludesNone;
  const held: Array<unknown> =
    isNot || value instanceof Includes
      ? (value as Includes).values
      : Array.isArray(value)
        ? value
        : [value];
  const pick: CreatedByPick = { isNot: isNot, userIds: [], actorTypes: [] };

  for (const entry of held) {
    const text: string =
      typeof entry === "string" || entry instanceof ObjectID
        ? entry.toString().trim()
        : "";
    const values: Array<string> = ObjectID.isValidUUID(text)
      ? pick.userIds
      : pick.actorTypes;

    if (text && !values.includes(text)) {
      values.push(text);
    }
  }

  return pick.userIds.length > 0 || pick.actorTypes.length > 0 ? pick : null;
};

// A filter each for the people and the kinds picked: a record that matches one is theirs.
const getGroupsOfPicked: (pick: CreatedByPick) => Array<FilterGroup> = (
  pick: CreatedByPick,
): Array<FilterGroup> => {
  const groups: Array<FilterGroup> = [];

  if (pick.userIds.length > 0) {
    groups.push({ [CREATED_BY_USER_ID_COLUMN]: new Includes(pick.userIds) });
  }

  if (pick.actorTypes.length > 0) {
    groups.push({
      [CREATED_BY_ACTOR_TYPE_COLUMN]: new Includes(pick.actorTypes),
    });
  }

  return groups;
};

/*
 * One filter for the records nobody and nothing picked created. A record
 * that does not say who created it is among them: from before OneUptime
 * kept it, or made by what is no person.
 */
const getGroupOfOthers: (pick: CreatedByPick) => FilterGroup = (
  pick: CreatedByPick,
): FilterGroup => {
  return {
    ...(pick.userIds.length > 0
      ? { [CREATED_BY_USER_ID_COLUMN]: new IncludesNoneOrNull(pick.userIds) }
      : {}),
    ...(pick.actorTypes.length > 0
      ? {
          [CREATED_BY_ACTOR_TYPE_COLUMN]: new IncludesNoneOrNull(
            pick.actorTypes,
          ),
        }
      : {}),
  };
};

/*
 * The filter with groups of its own that the page's list is read by already
 * (a status chip over several columns, ResourceFacet's toFilterGroups), and
 * the creator besides: a query holds one FilterGroups.
 */
const withFilterGroups: (
  existing: FilterGroups,
  pick: CreatedByPick,
) => FilterGroups = (
  existing: FilterGroups,
  pick: CreatedByPick,
): FilterGroups => {
  if (existing.match === FilterGroupsMatch.NoneOf) {
    return new FilterGroups({
      match: FilterGroupsMatch.NoneOf,
      groups: [
        ...existing.groups,
        // None of "the others" matches: it is one of theirs.
        ...(pick.isNot ? getGroupsOfPicked(pick) : [getGroupOfOthers(pick)]),
      ],
    });
  }

  const creators: Array<FilterGroup> = pick.isNot
    ? [getGroupOfOthers(pick)]
    : getGroupsOfPicked(pick);

  return new FilterGroups({
    match: FilterGroupsMatch.AnyOf,
    groups: existing.groups.flatMap(
      (group: FilterGroup): Array<FilterGroup> => {
        return creators.map((creator: FilterGroup): FilterGroup => {
          // A creator the page's own group names is a bound of its list.
          return { ...creator, ...group };
        });
      },
    ),
  });
};

/*
 * Whether a query, or the fields of a column or a filter, name who created
 * a record: a page's list of what one person added, a list with a column of
 * its own for it. A query names it in its groups too.
 */
export const namesCreator: (fields: unknown) => boolean = (
  fields: unknown,
): boolean => {
  if (!fields || typeof fields !== "object") {
    return false;
  }

  const groups: unknown = (fields as Record<string, unknown>)[
    FILTER_GROUPS_QUERY_KEY
  ];

  return (
    [
      CREATED_BY_USER_ID_COLUMN,
      CREATED_BY_USER_COLUMN,
      CREATED_BY_ACTOR_TYPE_COLUMN,
    ].some((column: string): boolean => {
      return column in fields;
    }) ||
    (groups instanceof FilterGroups && groups.groups.some(namesCreator))
  );
};

/*
 * The query a list is read with, with who created its records in the
 * columns that say it in place of the filter's own key. A query without the
 * filter is handed back as it came.
 */
export const withCreatedByQuery: <TQuery extends GenericObject>(
  query: TQuery,
) => TQuery = <TQuery extends GenericObject>(query: TQuery): TQuery => {
  if (!(CREATED_BY_FILTER_KEY in query)) {
    return query;
  }

  const { [CREATED_BY_FILTER_KEY]: value, ...rest } = query as Record<
    string,
    unknown
  >;
  const pick: CreatedByPick | null = readCreatedByPick(value);

  if (!pick) {
    return rest as TQuery;
  }

  const existing: unknown = rest[FILTER_GROUPS_QUERY_KEY];

  if (existing instanceof FilterGroups) {
    return {
      ...rest,
      [FILTER_GROUPS_QUERY_KEY]: withFilterGroups(existing, pick),
    } as TQuery;
  }

  const groups: Array<FilterGroup> = pick.isNot
    ? [getGroupOfOthers(pick)]
    : getGroupsOfPicked(pick);

  /*
   * One filter is a condition on the list's own columns, as any other. Two
   * are one or the other, which takes groups - and so does one beside a
   * creator the page's own query names, whose place it must not take.
   */
  return {
    ...rest,
    ...(groups.length === 1 && !namesCreator(rest)
      ? groups[0]
      : { [FILTER_GROUPS_QUERY_KEY]: new FilterGroups({ groups: groups }) }),
  } as TQuery;
};
