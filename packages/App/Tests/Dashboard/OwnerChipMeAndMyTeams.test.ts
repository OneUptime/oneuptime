import {
  OWNER_ME_KEY,
  OWNER_ME_LABEL,
  OWNER_MY_TEAMS_KEY,
  OWNER_MY_TEAMS_LABEL,
  OWNER_NO_TEAMS_SUBLABEL,
  OwnerChipViewer,
  buildOwnerFacetQuery,
  getMeOwnerChipOption,
  getMyTeamsOwnerChipOption,
  getMyTeamsSublabel,
  getOwnerChipKnownOptions,
  getOwnerQuickPickOptions,
  getPickedOwners,
  mergeOwnerFacetIntoQuery,
  parseOwnerKey,
} from "../../FeatureSet/Dashboard/src/Components/ResourceOwners/OwnerFacetQuery";
import {
  FilterChipDropdownOption,
  FilterOperator,
  getFilterChipOptionLabel,
} from "../../FeatureSet/Dashboard/src/Components/ResourceOwners/FilterChipDropdownTypes";
import {
  FacetSelectionState,
  parseFacetSelectionState,
} from "../../FeatureSet/Dashboard/src/Components/ResourceOwners/FacetSelectionState";
import OwnedByFilter from "Common/Server/Types/Database/OwnedByFilter";
import OwnedBy, {
  MAX_OWNED_BY_IDS,
  OWNED_BY_QUERY_KEY,
  OwnedByMatch,
} from "Common/Types/BaseDatabase/OwnedBy";
import DatabaseCommonInteractionProps from "Common/Types/BaseDatabase/DatabaseCommonInteractionProps";
import BadDataException from "Common/Types/Exception/BadDataException";
import { JSONObject } from "Common/Types/JSON";
import JSONFunctions from "Common/Types/JSONFunctions";
import ObjectID from "Common/Types/ObjectID";
import {
  createTranslator,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * ME AND MY TEAMS IN THE OWNER CHIP (#12702).
 *
 * "In shared projects the Owner filter lists people alphabetically, which
 * pushes teams below the fold" - so the chip lists, above the people and
 * teams it finds, Me (the person reading the list) and My teams (the teams
 * they are a member of in the project, for someone in a team).
 *
 * Both are picked as words ("me", "my-teams") and stay words: in the
 * chip's state, in the link, in a saved view shared with the project, and
 * in the query, where the server reads them for each request (OwnedBy.me,
 * myTeams; OwnedByFilter.readForCaller). So "Owner is Me" lists the records
 * of whoever opens the view, never the records of the person who saved
 * it, and My teams follows a person into and out of teams. Nothing in the
 * browser turns them into ids, and nothing the browser sends names anyone
 * else's teams.
 */

const ADA: string = "0d4c9b2e-6a3f-4e1d-9b7a-2c5e8f1a3b60";
const GRACE: string = "1e5dac3f-7b40-4f2e-8c8b-3d6f9a2b4c71";
const SRE_TEAM: string = "2f6ebd40-8c51-4a3f-9d9c-4e7a0b3c5d82";
const PAYMENTS_TEAM: string = "3a7fce51-9d62-4b40-8eaa-5f8b1c4d6e93";

const ADA_VIEWER: OwnerChipViewer = {
  userId: ADA,
  name: "Ada Lovelace",
  hasProfilePicture: true,
};

const LOCALES_DIR: string = path.join(
  __dirname,
  "..",
  "..",
  "FeatureSet",
  "Dashboard",
  "src",
  "Locales",
);

// The Dashboard's words in a language, as its locale file has them.
const translatorFor: (language: string) => Translator = (
  language: string,
): Translator => {
  if (language === "en") {
    return createTranslator(undefined, "en");
  }

  const values: Record<string, string> = JSON.parse(
    fs.readFileSync(path.join(LOCALES_DIR, `${language}.json`), "utf8"),
  ) as Record<string, string>;

  return createTranslator((text: string): string | undefined => {
    return values[text];
  }, language);
};

const ENGLISH: Translator = translatorFor("en");

const valuesOf: (options: Array<FilterChipDropdownOption>) => Array<string> = (
  options: Array<FilterChipDropdownOption>,
): Array<string> => {
  return options.map((option: FilterChipDropdownOption): string => {
    return option.value;
  });
};

// What the server reads for one person: their id and their teams.
const propsOf: (data: {
  userId?: string | undefined;
  teamIds?: Array<string> | undefined;
}) => DatabaseCommonInteractionProps = (data: {
  userId?: string | undefined;
  teamIds?: Array<string> | undefined;
}): DatabaseCommonInteractionProps => {
  return {
    ...(data.userId ? { userId: new ObjectID(data.userId) } : {}),
    ...(data.teamIds
      ? {
          userTeamIds: data.teamIds.map((id: string): ObjectID => {
            return new ObjectID(id);
          }),
        }
      : {}),
  } as DatabaseCommonInteractionProps;
};

// A query as it travels: serialized by the browser, read by the server.
const sentAndRead: (query: JSONObject) => JSONObject = (
  query: JSONObject,
): JSONObject => {
  return JSONFunctions.deserialize(
    JSON.parse(JSON.stringify(JSONFunctions.serialize(query))) as JSONObject,
  );
};

describe("Me and My teams: their keys and their names", () => {
  test("picked as words, which name no person or team by id", () => {
    expect([OWNER_ME_KEY, OWNER_MY_TEAMS_KEY]).toEqual(["me", "my-teams"]);

    // Neither reads as a person's or a team's key.
    expect(parseOwnerKey(OWNER_ME_KEY)).toBeNull();
    expect(parseOwnerKey(OWNER_MY_TEAMS_KEY)).toBeNull();
  });

  test("named in the reader's words, wherever the chip draws them", () => {
    expect([OWNER_ME_LABEL, OWNER_MY_TEAMS_LABEL]).toEqual(["Me", "My teams"]);

    const me: FilterChipDropdownOption = getMeOwnerChipOption(ADA_VIEWER);
    const myTeams: FilterChipDropdownOption = getMyTeamsOwnerChipOption();

    expect([
      getFilterChipOptionLabel(me, ENGLISH),
      getFilterChipOptionLabel(myTeams, ENGLISH),
    ]).toEqual(["Me", "My teams"]);

    for (const [language, words] of [
      ["de", ["Ich", "Meine Teams"]],
      ["fr", ["Moi", "Mes équipes"]],
      ["ja", ["自分", "自分のチーム"]],
      ["ar", ["أنا", "فرقي"]],
    ] as Array<[string, Array<string>]>) {
      const translator: Translator = translatorFor(language);

      expect({
        language,
        words: [
          getFilterChipOptionLabel(me, translator),
          getFilterChipOptionLabel(myTeams, translator),
        ],
      }).toEqual({ language, words });
    }
  });

  test("every Dashboard language words Me, My teams and the sublabel for someone in no team", () => {
    const languages: Array<string> = fs
      .readdirSync(LOCALES_DIR)
      .filter((file: string): boolean => {
        return file.endsWith(".json") && file !== "en.json";
      })
      .map((file: string): string => {
        return file.replace(/\.json$/, "");
      });

    expect(languages.length).toBeGreaterThanOrEqual(17);

    for (const language of languages) {
      const values: Record<string, string> = JSON.parse(
        fs.readFileSync(path.join(LOCALES_DIR, `${language}.json`), "utf8"),
      ) as Record<string, string>;

      for (const key of [
        OWNER_ME_LABEL,
        OWNER_MY_TEAMS_LABEL,
        OWNER_NO_TEAMS_SUBLABEL,
      ]) {
        expect({
          language,
          key,
          isWorded: Boolean(values[key]) && values[key] !== key,
        }).toEqual({ language, key, isWorded: true });
      }
    }
  });
});

describe("Me and My teams: how the chip draws them", () => {
  test("Me is drawn as the person signed in: their picture, or their initials in their colour", () => {
    expect(getMeOwnerChipOption(ADA_VIEWER)).toEqual({
      value: "me",
      label: "Me",
      translatesLabel: true,
      person: {
        kind: "user",
        userId: ADA,
        hasProfilePicture: true,
        name: "Ada Lovelace",
      },
    });

    // Someone with no picture: their initials, from their name.
    expect(
      getMeOwnerChipOption({ ...ADA_VIEWER, hasProfilePicture: false }).person,
    ).toEqual({
      kind: "user",
      userId: ADA,
      hasProfilePicture: false,
      name: "Ada Lovelace",
    });

    // Nobody signed in: still Me, drawn from its own name.
    expect(getMeOwnerChipOption(null).person).toEqual({
      kind: "user",
      userId: undefined,
      hasProfilePicture: false,
      name: undefined,
    });
  });

  test("My teams is drawn as teams, never as one team or as somebody", () => {
    expect(getMyTeamsOwnerChipOption()).toEqual({
      value: "my-teams",
      label: "My teams",
      translatesLabel: true,
      person: { kind: "team", isTeams: true },
    });
    expect(getMyTeamsOwnerChipOption("SRE, Payments").sublabel).toBe(
      "SRE, Payments",
    );
  });

  test("neither sits under People or Teams: they come before both headings", () => {
    for (const option of getOwnerChipKnownOptions(ADA_VIEWER)) {
      expect(option.group).toBeUndefined();
    }
  });

  test("under My teams, the reader's teams by name, in their language's list", () => {
    expect(
      getMyTeamsSublabel({
        teamNames: ["SRE", "Payments"],
        translator: ENGLISH,
      }),
    ).toBe("SRE, Payments");
    expect(
      getMyTeamsSublabel({
        teamNames: ["SRE", "Payments"],
        translator: translatorFor("ja"),
      }),
    ).toBe("SRE、Payments");
    expect(
      getMyTeamsSublabel({ teamNames: ["SRE"], translator: ENGLISH }),
    ).toBe("SRE");
  });

  test("for someone in no team, that they are in none; nothing while their teams are not known", () => {
    expect(getMyTeamsSublabel({ teamNames: [], translator: ENGLISH })).toBe(
      "You are not in any team",
    );
    expect(
      getMyTeamsSublabel({ teamNames: [], translator: translatorFor("de") }),
    ).toBe("Sie sind in keinem Team");
    expect(
      getMyTeamsSublabel({ teamNames: null, translator: ENGLISH }),
    ).toBeUndefined();
  });

  test("a chip a link or a view brings back knows them without a read", () => {
    const known: Array<FilterChipDropdownOption> =
      getOwnerChipKnownOptions(ADA_VIEWER);

    expect(valuesOf(known)).toEqual(["me", "my-teams"]);
    expect(known[0]).toEqual(getMeOwnerChipOption(ADA_VIEWER));
    expect(known[1]).toEqual(getMyTeamsOwnerChipOption());
  });
});

describe("Me and My teams: what the chip lists first", () => {
  const listed: (data: {
    searchText?: string;
    myTeamNames: Array<string> | null;
    pickedKeys?: Array<string>;
    translator?: Translator;
  }) => Array<FilterChipDropdownOption> = (data: {
    searchText?: string;
    myTeamNames: Array<string> | null;
    pickedKeys?: Array<string>;
    translator?: Translator;
  }): Array<FilterChipDropdownOption> => {
    return getOwnerQuickPickOptions({
      searchText: data.searchText || "",
      viewer: ADA_VIEWER,
      myTeamNames: data.myTeamNames,
      pickedKeys: data.pickedKeys || [],
      translator: data.translator || ENGLISH,
    });
  };

  test("someone in a team: Me, then My teams with their teams' names", () => {
    const options: Array<FilterChipDropdownOption> = listed({
      myTeamNames: ["SRE", "Payments"],
    });

    expect(valuesOf(options)).toEqual(["me", "my-teams"]);
    expect(options[1]!.sublabel).toBe("SRE, Payments");
  });

  test("someone in no team: Me alone - My teams would list nothing", () => {
    expect(valuesOf(listed({ myTeamNames: [] }))).toEqual(["me"]);
  });

  test("their teams could not be read: Me alone, rather than a My teams that may be empty", () => {
    expect(valuesOf(listed({ myTeamNames: null }))).toEqual(["me"]);
  });

  test("someone in no team with My teams picked, from a view or a link: listed, to take out, saying they are in none", () => {
    const options: Array<FilterChipDropdownOption> = listed({
      myTeamNames: [],
      pickedKeys: ["my-teams"],
    });

    expect(valuesOf(options)).toEqual(["me", "my-teams"]);
    expect(options[1]!.sublabel).toBe("You are not in any team");

    // Their teams unknown: listed too, saying nothing of them.
    const unknown: Array<FilterChipDropdownOption> = listed({
      myTeamNames: null,
      pickedKeys: ["my-teams"],
    });

    expect(valuesOf(unknown)).toEqual(["me", "my-teams"]);
    expect(unknown[1]!.sublabel).toBeUndefined();
  });

  test("a search lists them when it is part of their name, in any case", () => {
    const inTeams: Array<string> = ["SRE"];

    expect(
      valuesOf(listed({ searchText: "me", myTeamNames: inTeams })),
    ).toEqual(["me"]);
    expect(
      valuesOf(listed({ searchText: " TEAM ", myTeamNames: inTeams })),
    ).toEqual(["my-teams"]);
    expect(
      valuesOf(listed({ searchText: "my", myTeamNames: inTeams })),
    ).toEqual(["my-teams"]);
    // A person's name: the people and teams found, not these.
    expect(
      valuesOf(listed({ searchText: "ada", myTeamNames: inTeams })),
    ).toEqual([]);
  });

  test("a search is read in the reader's words", () => {
    const german: Translator = translatorFor("de");

    expect(
      valuesOf(
        listed({ searchText: "ich", myTeamNames: ["SRE"], translator: german }),
      ),
    ).toEqual(["me"]);
    expect(
      valuesOf(
        listed({
          searchText: "meine",
          myTeamNames: ["SRE"],
          translator: german,
        }),
      ),
    ).toEqual(["my-teams"]);
  });
});

describe("Me and My teams: what the chip asks the server for", () => {
  test.each([
    ["is", OwnedByMatch.AnyOf],
    ["is_not", OwnedByMatch.NoneOf],
  ] as Array<[FilterOperator, OwnedByMatch]>)(
    "%s Me: the records the person reading owns, as a word - not their id",
    (operator: FilterOperator, match: OwnedByMatch) => {
      expect(
        buildOwnerFacetQuery({ operator, ownerKeys: ["me"] })!.toJSON(),
      ).toEqual({
        _type: "OwnedBy",
        match: match,
        userIds: [],
        teamIds: [],
        me: true,
      });
    },
  );

  test("My teams: the records their teams own, as a word - not the teams' ids", () => {
    expect(
      buildOwnerFacetQuery({
        operator: "is",
        ownerKeys: ["my-teams"],
      })!.toJSON(),
    ).toEqual({
      _type: "OwnedBy",
      match: OwnedByMatch.AnyOf,
      userIds: [],
      teamIds: [],
      myTeams: true,
    });
  });

  test("with people and teams picked by name, all of them", () => {
    expect(
      buildOwnerFacetQuery({
        operator: "is",
        ownerKeys: ["me", `user:${GRACE}`, "my-teams", `team:${SRE_TEAM}`],
      })!.toJSON(),
    ).toEqual({
      _type: "OwnedBy",
      match: OwnedByMatch.AnyOf,
      userIds: [GRACE],
      teamIds: [SRE_TEAM],
      me: true,
      myTeams: true,
    });
  });

  test("is empty and is not empty ask whether a record has owners, whoever was picked", () => {
    for (const [operator, match] of [
      ["is_empty", OwnedByMatch.NoOwner],
      ["is_not_empty", OwnedByMatch.AnyOwner],
    ] as Array<[FilterOperator, OwnedByMatch]>) {
      expect(
        buildOwnerFacetQuery({
          operator,
          ownerKeys: ["me", "my-teams"],
        })!.toJSON(),
      ).toEqual({ _type: "OwnedBy", match, userIds: [], teamIds: [] });
    }
  });

  test("picked once however often a link repeats them, and never crowded out by a long link", () => {
    expect(getPickedOwners(["me", "me", "my-teams", "my-teams"])).toEqual({
      userIds: [],
      teamIds: [],
      me: true,
      myTeams: true,
    });

    const many: Array<string> = Array.from(
      { length: MAX_OWNED_BY_IDS + 10 },
      (): string => {
        return `user:${ObjectID.generate().toString()}`;
      },
    );
    const picked: ReturnType<typeof getPickedOwners> = getPickedOwners([
      ...many,
      "me",
      "my-teams",
    ]);

    expect(picked.userIds.length).toBe(MAX_OWNED_BY_IDS);
    expect([picked.me, picked.myTeams]).toEqual([true, true]);
  });

  test("a table notices a pick of Me or My teams (its query is compared as JSON)", () => {
    const queries: Array<string> = [
      [],
      ["me"],
      ["my-teams"],
      ["me", "my-teams"],
      [`user:${ADA}`],
    ].map((ownerKeys: Array<string>): string => {
      return JSON.stringify(
        mergeOwnerFacetIntoQuery({ query: {}, operator: "is", ownerKeys }),
      );
    });

    expect(new Set(queries).size).toBe(queries.length);
  });
});

describe("Me and My teams: kept in a link or a saved view, read for whoever opens it", () => {
  // What the chip keeps: in the link (TableFilterUrlState) and in a saved view alike.
  const KEPT: JSONObject = {
    selectedOwnerKeys: ["me", "my-teams"],
    ownerOperator: "is",
  };

  test("the link and the view keep the words, never the ids of the person who kept them", () => {
    const sent: string = JSON.stringify(JSONFunctions.serialize(KEPT));

    expect(sent).not.toContain(ADA);
    expect(sent).not.toContain(SRE_TEAM);

    const restored: FacetSelectionState = parseFacetSelectionState(
      JSONFunctions.deserialize(JSON.parse(sent) as JSONObject),
    );

    expect(restored.selectedOwnerKeys).toEqual(["me", "my-teams"]);
    expect(restored.ownerOperator).toBe("is");
  });

  test("the query of a restored view names nobody by id: the same for whoever opens it", () => {
    const restored: FacetSelectionState = parseFacetSelectionState(KEPT);
    const query: JSONObject = mergeOwnerFacetIntoQuery({
      query: { isArchived: false } as JSONObject,
      operator: restored.ownerOperator,
      ownerKeys: restored.selectedOwnerKeys,
    });

    expect(
      JSON.parse(JSON.stringify(JSONFunctions.serialize(query)))[
        OWNED_BY_QUERY_KEY
      ],
    ).toEqual({
      _type: "OwnedBy",
      match: "AnyOf",
      userIds: [],
      teamIds: [],
      me: true,
      myTeams: true,
    });
  });

  test("opened by Ada, it lists Ada's and her teams'; opened by Grace, Grace's and hers", () => {
    const query: JSONObject = mergeOwnerFacetIntoQuery({
      query: {} as JSONObject,
      operator: "is",
      ownerKeys: ["me", "my-teams"],
    });

    const forAda: OwnedBy = OwnedByFilter.readForCaller(
      sentAndRead(query),
      propsOf({ userId: ADA, teamIds: [SRE_TEAM, PAYMENTS_TEAM] }),
    )[OWNED_BY_QUERY_KEY] as OwnedBy;
    const forGrace: OwnedBy = OwnedByFilter.readForCaller(
      sentAndRead(query),
      propsOf({ userId: GRACE, teamIds: [PAYMENTS_TEAM] }),
    )[OWNED_BY_QUERY_KEY] as OwnedBy;

    expect([forAda.getOwnerUserIds(), forAda.getOwnerTeamIds()]).toEqual([
      [ADA],
      [SRE_TEAM, PAYMENTS_TEAM],
    ]);
    expect([forGrace.getOwnerUserIds(), forGrace.getOwnerTeamIds()]).toEqual([
      [GRACE],
      [PAYMENTS_TEAM],
    ]);
  });

  test("My teams follows Ada as she leaves a team: read again, it names the teams she is in now", () => {
    const query: JSONObject = mergeOwnerFacetIntoQuery({
      query: {} as JSONObject,
      operator: "is",
      ownerKeys: ["my-teams"],
    });

    const before: OwnedBy = OwnedByFilter.readForCaller(
      sentAndRead(query),
      propsOf({ userId: ADA, teamIds: [SRE_TEAM, PAYMENTS_TEAM] }),
    )[OWNED_BY_QUERY_KEY] as OwnedBy;
    const after: OwnedBy = OwnedByFilter.readForCaller(
      sentAndRead(query),
      propsOf({ userId: ADA, teamIds: [PAYMENTS_TEAM] }),
    )[OWNED_BY_QUERY_KEY] as OwnedBy;
    const inNone: OwnedBy = OwnedByFilter.readForCaller(
      sentAndRead(query),
      propsOf({ userId: ADA, teamIds: [] }),
    )[OWNED_BY_QUERY_KEY] as OwnedBy;

    expect(before.getOwnerTeamIds()).toEqual([SRE_TEAM, PAYMENTS_TEAM]);
    expect(after.getOwnerTeamIds()).toEqual([PAYMENTS_TEAM]);
    // In no team: My teams names none, so "is My teams" lists no record.
    expect(inNone.getOwnerTeamIds()).toEqual([]);
  });

  test("a query no person sends - an API key's - is refused, not read as naming nobody", () => {
    const query: JSONObject = mergeOwnerFacetIntoQuery({
      query: {} as JSONObject,
      operator: "is",
      ownerKeys: ["me"],
    });

    expect(() => {
      return OwnedByFilter.readForCaller(sentAndRead(query), propsOf({}));
    }).toThrow(BadDataException);
  });

  test("nothing the browser sends can name another person's teams: they come from the server's own reading of the caller", () => {
    const sent: JSONObject = JSON.parse(
      JSON.stringify(
        JSONFunctions.serialize(
          mergeOwnerFacetIntoQuery({
            query: {} as JSONObject,
            operator: "is",
            ownerKeys: ["my-teams"],
          }),
        ),
      ),
    ) as JSONObject;

    // A hand-made request that says whose teams it means is read for its sender all the same.
    (sent[OWNED_BY_QUERY_KEY] as JSONObject)["myTeamsOf"] = ADA;

    const read: OwnedBy = OwnedByFilter.readForCaller(
      JSONFunctions.deserialize(sent),
      propsOf({ userId: GRACE, teamIds: [PAYMENTS_TEAM] }),
    )[OWNED_BY_QUERY_KEY] as OwnedBy;

    expect(read.getOwnerTeamIds()).toEqual([PAYMENTS_TEAM]);
    expect(JSON.stringify(read.toJSON())).not.toContain(PAYMENTS_TEAM);
  });
});
