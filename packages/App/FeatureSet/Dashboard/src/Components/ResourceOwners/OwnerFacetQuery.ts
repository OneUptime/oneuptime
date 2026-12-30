import {
  FilterChipDropdownOption,
  FilterOperator,
} from "./FilterChipDropdownTypes";
import OwnedBy, {
  MAX_OWNED_BY_IDS,
  OwnedByMatch,
  OWNED_BY_QUERY_KEY,
} from "Common/Types/BaseDatabase/OwnedBy";
import ObjectID from "Common/Types/ObjectID";
import { formatList } from "Common/Types/Translator";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import type { SharedNameFacts } from "Common/UI/Utils/SharedNameOptions";

/*
 * WHAT THE OWNER CHIP PUTS IN A LIST'S QUERY.
 *
 * The chip offers people and teams in one list, each picked as a key that
 * says which it is ("user:<id>", "team:<id>"), under four operators. Its
 * query is one filter the server answers in the list's own query
 * (`owners: OwnedBy` - Common/Types/BaseDatabase/OwnedBy):
 *
 *   - is            the records one of the picked people or teams owns;
 *   - is not        the records none of them owns, unowned ones included;
 *   - is empty      the records nobody owns;
 *   - is not empty  the records someone owns.
 *
 * A person stands for themselves and a team for itself: picking a team does
 * not bring in what its members own, nor picking a person what their teams
 * own. The chip used to ask the owner tables for the ids of the records the
 * picks own and send those ids back - up to ten thousand of them, in no
 * order, so a team that owned more lost the rest - and its "is empty" and
 * "is not empty" filtered nothing at all (the one listed nothing, the other
 * everything). React-free, so the App's tests read it.
 *
 * Above the people and teams the chip lists Me and My teams (#12702): the
 * person reading the list and the teams they are a member of, picked as
 * words ("me", "my-teams") that stay words in the link and in a saved view.
 * The filter carries them as words too (OwnedBy.me, myTeams) and the server
 * reads them for each request, so a view saved as "Owner is Me" lists the
 * records of whoever opens it, and My teams follows a person into and out
 * of teams. Nothing in the browser turns them into ids.
 */

// What a picked key names: a person or a team.
export type OwnerSelectionKind = "user" | "team";

export const OWNER_KEY_PREFIX: { user: "user:"; team: "team:" } = {
  user: "user:",
  team: "team:",
};

// The keys Me and My teams are picked by, kept as they are.
export const OWNER_ME_KEY: string = "me";
export const OWNER_MY_TEAMS_KEY: string = "my-teams";

// Their names, drawn in the reader's words (translatesLabel).
export const OWNER_ME_LABEL: string = translationKey("Me");
export const OWNER_MY_TEAMS_LABEL: string = translationKey("My teams");

// Under My teams, for a reader in no team who has it picked.
export const OWNER_NO_TEAMS_SUBLABEL: string = translationKey(
  "You are not in any team",
);

export interface OwnerKey {
  kind: OwnerSelectionKind;
  id: string;
}

// The person or team a picked key names, or null for a key of neither.
export const parseOwnerKey: (key: string) => OwnerKey | null = (
  key: string,
): OwnerKey | null => {
  if (typeof key !== "string") {
    return null;
  }

  if (key.startsWith(OWNER_KEY_PREFIX.user)) {
    return { kind: "user", id: key.slice(OWNER_KEY_PREFIX.user.length) };
  }

  if (key.startsWith(OWNER_KEY_PREFIX.team)) {
    return { kind: "team", id: key.slice(OWNER_KEY_PREFIX.team.length) };
  }

  return null;
};

// The key the chip picks a person by, and a team by.
export const getOwnerKey: (owner: OwnerKey) => string = (
  owner: OwnerKey,
): string => {
  return `${OWNER_KEY_PREFIX[owner.kind]}${owner.id}`;
};

// A person or a team the chip can offer, as the people picker found them.
export interface OwnerChipCandidate extends OwnerKey {
  name: string;
  hasProfilePicture?: boolean | undefined;
  // A team's: what tells it from another team of its name (#10064).
  sharedName?: SharedNameFacts | undefined;
}

// The headings the chip lists people and teams under, as the picker does.
export const OWNER_CHIP_GROUPS: Record<OwnerSelectionKind, string> = {
  user: translationKey("People"),
  team: translationKey("Teams"),
};

/*
 * A person or a team as the Owner chip lists it: picked by its key, under
 * People or Teams, and drawn with the avatar the Owners column beside the
 * chip gives them (FilterChipDropdownOption.person) - the same colour for
 * the same person, a team as a team.
 */
export const getOwnerChipOption: (
  candidate: OwnerChipCandidate,
) => FilterChipDropdownOption = (
  candidate: OwnerChipCandidate,
): FilterChipDropdownOption => {
  return {
    value: getOwnerKey({ kind: candidate.kind, id: candidate.id }),
    label: candidate.name,
    group: OWNER_CHIP_GROUPS[candidate.kind],
    person: {
      kind: candidate.kind,
      userId: candidate.kind === "user" ? candidate.id : undefined,
      hasProfilePicture:
        candidate.kind === "user" && Boolean(candidate.hasProfilePicture),
    },
    ...(candidate.sharedName ? { sharedName: candidate.sharedName } : {}),
  };
};

// The person signed in, as Me is drawn.
export interface OwnerChipViewer {
  userId: string;
  // Their name, or their email where they have none: as the Owners column names them.
  name: string;
  hasProfilePicture: boolean;
}

/*
 * Me, as the chip lists it: named "Me" in the reader's words, and drawn as
 * the Owners column draws the person signed in - their picture, or their
 * initials in their colour - so it is plain who that is.
 */
export const getMeOwnerChipOption: (
  viewer: OwnerChipViewer | null,
) => FilterChipDropdownOption = (
  viewer: OwnerChipViewer | null,
): FilterChipDropdownOption => {
  return {
    value: OWNER_ME_KEY,
    label: OWNER_ME_LABEL,
    translatesLabel: true,
    person: {
      kind: "user",
      userId: viewer?.userId || undefined,
      hasProfilePicture: Boolean(viewer?.userId && viewer.hasProfilePicture),
      name: viewer?.name || undefined,
    },
  };
};

/*
 * My teams, as the chip lists it: named "My teams" in the reader's words and
 * drawn as teams, with `sublabel` under it (getMyTeamsSublabel).
 */
export const getMyTeamsOwnerChipOption: (
  sublabel?: string | undefined,
) => FilterChipDropdownOption = (
  sublabel?: string | undefined,
): FilterChipDropdownOption => {
  return {
    value: OWNER_MY_TEAMS_KEY,
    label: OWNER_MY_TEAMS_LABEL,
    translatesLabel: true,
    ...(sublabel ? { sublabel: sublabel } : {}),
    person: { kind: "team", isTeams: true },
  };
};

/*
 * What My teams says under it: the reader's teams by name ("Payments, SRE"),
 * so it is plain which they are, or, for a reader in no team, that they are
 * in none - nothing while their teams are not known (null).
 */
export const getMyTeamsSublabel: (data: {
  teamNames: Array<string> | null;
  translator: Translator;
}) => string | undefined = (data: {
  teamNames: Array<string> | null;
  translator: Translator;
}): string | undefined => {
  if (!data.teamNames) {
    return undefined;
  }

  if (data.teamNames.length > 0) {
    return formatList(data.teamNames, data.translator);
  }

  return (
    data.translator.translateText(OWNER_NO_TEAMS_SUBLABEL) ||
    OWNER_NO_TEAMS_SUBLABEL
  );
};

/*
 * Me and My teams as a picked chip draws them, from a link or a saved view
 * too: known without reading anything (FilterChipDropdown's knownOptions),
 * so the chip never shows their keys while the people and teams are read.
 */
export const getOwnerChipKnownOptions: (
  viewer: OwnerChipViewer | null,
) => Array<FilterChipDropdownOption> = (
  viewer: OwnerChipViewer | null,
): Array<FilterChipDropdownOption> => {
  return [getMeOwnerChipOption(viewer), getMyTeamsOwnerChipOption()];
};

/*
 * What the chip lists first, above People and Teams: Me, and My teams for
 * a reader in a team - or for one in none who has it picked, from a view or
 * a link, so it can be taken out. While nothing is searched, or when the
 * search is part of their name in the reader's words. `myTeamNames` is
 * null when the reader's teams could not be read: My teams is then listed
 * only when it is picked.
 */
export const getOwnerQuickPickOptions: (data: {
  searchText: string;
  viewer: OwnerChipViewer | null;
  myTeamNames: Array<string> | null;
  pickedKeys: Array<string>;
  translator: Translator;
}) => Array<FilterChipDropdownOption> = (data: {
  searchText: string;
  viewer: OwnerChipViewer | null;
  myTeamNames: Array<string> | null;
  pickedKeys: Array<string>;
  translator: Translator;
}): Array<FilterChipDropdownOption> => {
  const search: string = (data.searchText || "").trim().toLocaleLowerCase();

  const isSearchedFor: (label: string) => boolean = (
    label: string,
  ): boolean => {
    if (!search) {
      return true;
    }

    return (data.translator.translateText(label) || label)
      .toLocaleLowerCase()
      .includes(search);
  };

  const options: Array<FilterChipDropdownOption> = [];

  if (isSearchedFor(OWNER_ME_LABEL)) {
    options.push(getMeOwnerChipOption(data.viewer));
  }

  const isInATeam: boolean = Boolean(
    data.myTeamNames && data.myTeamNames.length > 0,
  );
  const isMyTeamsPicked: boolean = (data.pickedKeys || []).includes(
    OWNER_MY_TEAMS_KEY,
  );

  if ((isInATeam || isMyTeamsPicked) && isSearchedFor(OWNER_MY_TEAMS_LABEL)) {
    options.push(
      getMyTeamsOwnerChipOption(
        getMyTeamsSublabel({
          teamNames: data.myTeamNames,
          translator: data.translator,
        }),
      ),
    );
  }

  return options;
};

// What the picked keys name: people and teams by id, and Me and My teams.
export interface PickedOwners {
  userIds: Array<string>;
  teamIds: Array<string>;
  me: boolean;
  myTeams: boolean;
}

/*
 * The people and the teams the picked keys name, and whether Me and My
 * teams are among them. A key that names none of these, or an id that is
 * no id - a link edited by hand, a view saved before a person was removed -
 * names nobody, and is left out rather than refused, as are picks past the
 * most one filter names (a link, again).
 */
export const getPickedOwners: (ownerKeys: Array<string>) => PickedOwners = (
  ownerKeys: Array<string>,
): PickedOwners => {
  const userIds: Array<string> = [];
  const teamIds: Array<string> = [];
  let me: boolean = false;
  let myTeams: boolean = false;

  for (const key of ownerKeys || []) {
    if (key === OWNER_ME_KEY) {
      me = true;
      continue;
    }

    if (key === OWNER_MY_TEAMS_KEY) {
      myTeams = true;
      continue;
    }

    if (userIds.length + teamIds.length >= MAX_OWNED_BY_IDS) {
      continue;
    }

    const owner: OwnerKey | null = parseOwnerKey(key);

    if (!owner || !ObjectID.isValidUUID(owner.id)) {
      continue;
    }

    const ids: Array<string> = owner.kind === "user" ? userIds : teamIds;

    if (!ids.includes(owner.id)) {
      ids.push(owner.id);
    }
  }

  return { userIds, teamIds, me, myTeams };
};

// People and teams picked, by their ids, and those of them that were found.
export interface OwnerPicksRead {
  picked: { userIds: Array<string>; teamIds: Array<string> };
  found: Array<OwnerChipCandidate>;
}

// The picks no longer in the project: a person removed, a team deleted.
export const getOwnerPicksNotFound: (
  read: OwnerPicksRead,
) => Array<OwnerKey> = (read: OwnerPicksRead): Array<OwnerKey> => {
  const foundKeys: Set<string> = new Set<string>(
    read.found.map((candidate: OwnerChipCandidate): string => {
      return getOwnerKey({
        kind: candidate.kind,
        id: candidate.id.toLowerCase(),
      });
    }),
  );

  return [
    ...read.picked.userIds.map((id: string): OwnerKey => {
      return { kind: "user", id };
    }),
    ...read.picked.teamIds.map((id: string): OwnerKey => {
      return { kind: "team", id };
    }),
  ].filter((pick: OwnerKey): boolean => {
    return !foundKeys.has(
      getOwnerKey({ kind: pick.kind, id: pick.id.toLowerCase() }),
    );
  });
};

/*
 * The chip's options for the picks a link or a saved view brought back:
 * the people and teams found, then one for each pick that is no longer in
 * the project - a person removed, a team deleted - named as the owners
 * picker names it ("Unknown user", "Deleted team"), never by its key: the
 * chip read "Owner · user:3a7fce51-9d62-...".
 */
export const getResolvedOwnerChipOptions: (
  data: OwnerPicksRead & {
    unknownNames: Record<OwnerSelectionKind, string>;
  },
) => Array<FilterChipDropdownOption> = (
  data: OwnerPicksRead & {
    unknownNames: Record<OwnerSelectionKind, string>;
  },
): Array<FilterChipDropdownOption> => {
  const options: Array<FilterChipDropdownOption> = [];
  const foundKeys: Set<string> = new Set<string>();

  for (const candidate of data.found) {
    const key: string = getOwnerKey({
      kind: candidate.kind,
      id: candidate.id.toLowerCase(),
    });

    if (foundKeys.has(key)) {
      continue;
    }

    foundKeys.add(key);
    options.push(getOwnerChipOption(candidate));
  }

  for (const pick of getOwnerPicksNotFound(data)) {
    options.push(
      getOwnerChipOption({
        kind: pick.kind,
        id: pick.id,
        name: data.unknownNames[pick.kind],
      }),
    );
  }

  return options;
};

/*
 * The chip's filter, or null when it filters nothing (no one picked under
 * "is" or "is not").
 */
export const buildOwnerFacetQuery: (data: {
  operator: FilterOperator;
  ownerKeys: Array<string>;
}) => OwnedBy | null = (data: {
  operator: FilterOperator;
  ownerKeys: Array<string>;
}): OwnedBy | null => {
  if (data.operator === "is_empty") {
    return new OwnedBy({ match: OwnedByMatch.NoOwner });
  }

  if (data.operator === "is_not_empty") {
    return new OwnedBy({ match: OwnedByMatch.AnyOwner });
  }

  const picked: PickedOwners = getPickedOwners(data.ownerKeys);

  if (
    picked.userIds.length === 0 &&
    picked.teamIds.length === 0 &&
    !picked.me &&
    !picked.myTeams
  ) {
    return null;
  }

  // Me and My teams go as words, for the server to read for whoever asks.
  return new OwnedBy({
    match:
      data.operator === "is_not" ? OwnedByMatch.NoneOf : OwnedByMatch.AnyOf,
    userIds: picked.userIds,
    teamIds: picked.teamIds,
    me: picked.me,
    myTeams: picked.myTeams,
  });
};

/*
 * `query` with the chip's filter under "owners", or the query as it was
 * when the chip filters nothing. The query is not changed in place.
 */
export const mergeOwnerFacetIntoQuery: <TQuery>(data: {
  query: TQuery;
  operator: FilterOperator;
  ownerKeys: Array<string>;
}) => TQuery = <TQuery>(data: {
  query: TQuery;
  operator: FilterOperator;
  ownerKeys: Array<string>;
}): TQuery => {
  const ownedBy: OwnedBy | null = buildOwnerFacetQuery({
    operator: data.operator,
    ownerKeys: data.ownerKeys,
  });

  if (!ownedBy) {
    return data.query;
  }

  return {
    ...(data.query as unknown as Record<string, unknown>),
    [OWNED_BY_QUERY_KEY]: ownedBy,
  } as unknown as TQuery;
};
