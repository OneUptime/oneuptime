import OwnedBy, {
  MAX_OWNED_BY_IDS,
  OWNED_BY_QUERY_KEY,
  OwnedByMatch,
} from "../../../Types/BaseDatabase/OwnedBy";
import BadDataException from "../../../Types/Exception/BadDataException";
import { JSONObject, ObjectType } from "../../../Types/JSON";
import JSONFunctions from "../../../Types/JSONFunctions";
import ObjectID from "../../../Types/ObjectID";
import SerializableObjectDictionary from "../../../Types/SerializableObjectDictionary";
import { describe, expect, test } from "@jest/globals";

/*
 * THE OWNERS FILTER (OwnedBy) AS IT TRAVELS: what a list's Owner chip puts in
 * its query, what the API takes as JSON, and what it refuses before anything
 * is read. The SQL it becomes is QueryHelperOwnedBy's; which records it
 * matches against a real database, OwnedByFilterPostgres's.
 */

const ADA: string = "0d4c9b2e-6a3f-4e1d-9b7a-2c5e8f1a3b60";
const GRACE: string = "1e5dac3f-7b40-4f2e-8c8b-3d6f9a2b4c71";
const SRE_TEAM: string = "2f6ebd40-8c51-4a3f-9d9c-4e7a0b3c5d82";
const PAYMENTS_TEAM: string = "3a7fce51-9d62-4b40-8eaa-5f8b1c4d6e93";

// How a refused team id is told, whatever the id was.
const INVALID_TEAM_ID_MESSAGE: RegExp =
  /^Invalid ID for "owners\.teamIds" in the query: .+\. An ID is a UUID, such as "550e8400-e29b-41d4-a716-446655440000"\.$/;

// What constructing it throws, or undefined.
const errorOf: (build: () => unknown) => Error | undefined = (
  build: () => unknown,
): Error | undefined => {
  try {
    build();
  } catch (error) {
    return error as Error;
  }

  return undefined;
};

describe("OwnedBy - a filter by the people and teams that own a record", () => {
  test("names people and teams, and matches any of them unless told otherwise", () => {
    const filter: OwnedBy = new OwnedBy({
      userIds: [ADA],
      teamIds: [SRE_TEAM],
    });

    expect(filter.match).toBe(OwnedByMatch.AnyOf);
    expect(filter.userIds).toEqual([ADA]);
    expect(filter.teamIds).toEqual([SRE_TEAM]);
  });

  test("takes ObjectIDs as well as text, and names each owner once", () => {
    const filter: OwnedBy = new OwnedBy({
      userIds: [new ObjectID(ADA), ADA, ADA.toUpperCase(), GRACE],
      teamIds: [new ObjectID(SRE_TEAM), SRE_TEAM],
    });

    expect(filter.userIds).toEqual([ADA, GRACE]);
    expect(filter.teamIds).toEqual([SRE_TEAM]);
  });

  test("owns its lists: changing what it was given or handed back changes nothing", () => {
    const userIds: Array<string> = [ADA];
    const filter: OwnedBy = new OwnedBy({ userIds: userIds });

    userIds.push(GRACE);
    filter.userIds.push(GRACE);
    (filter.toJSON()["userIds"] as Array<string>).push(GRACE);

    expect(filter.userIds).toEqual([ADA]);
  });

  test.each([
    [OwnedByMatch.AnyOf, { userIds: [ADA] }],
    [OwnedByMatch.AnyOf, { teamIds: [SRE_TEAM] }],
    [OwnedByMatch.NoneOf, { userIds: [ADA], teamIds: [PAYMENTS_TEAM] }],
    [OwnedByMatch.AnyOwner, {}],
    [OwnedByMatch.NoOwner, {}],
  ] as Array<[OwnedByMatch, JSONObject]>)(
    "%s round trips through the API's JSON",
    (match: OwnedByMatch, owners: JSONObject) => {
      const filter: OwnedBy = new OwnedBy({ ...owners, match: match });
      const serialized: JSONObject = JSONFunctions.serialize({
        [OWNED_BY_QUERY_KEY]: filter,
      });

      expect(serialized[OWNED_BY_QUERY_KEY]).toEqual({
        _type: ObjectType.OwnedBy,
        match: match,
        userIds: owners["userIds"] || [],
        teamIds: owners["teamIds"] || [],
      });

      // As the request body reaches the server: plain JSON, then rebuilt.
      const deserialized: JSONObject = JSONFunctions.deserialize(
        JSON.parse(JSON.stringify(serialized)),
      ) as JSONObject;
      const rebuilt: OwnedBy = deserialized[OWNED_BY_QUERY_KEY] as OwnedBy;

      expect(rebuilt).toBeInstanceOf(OwnedBy);
      expect(rebuilt.match).toBe(match);
      expect(rebuilt.userIds).toEqual(filter.userIds);
      expect(rebuilt.teamIds).toEqual(filter.teamIds);
    },
  );

  test("is registered for the API's JSON, so a request's filter is never a plain object", () => {
    expect(Object.values(ObjectType)).toContain("OwnedBy");
    expect(SerializableObjectDictionary[ObjectType.OwnedBy]).toBe(OwnedBy);
  });

  test("reads the API's JSON as a person writes it: no match is any of them", () => {
    const rebuilt: OwnedBy = OwnedBy.fromJSON({
      _type: ObjectType.OwnedBy,
      teamIds: [SRE_TEAM, PAYMENTS_TEAM],
    });

    expect(rebuilt.match).toBe(OwnedByMatch.AnyOf);
    expect(rebuilt.userIds).toEqual([]);
    expect(rebuilt.teamIds).toEqual([SRE_TEAM, PAYMENTS_TEAM]);
  });

  test("reads ids sent as serialized ObjectIDs too", () => {
    const rebuilt: OwnedBy = OwnedBy.fromJSON({
      _type: ObjectType.OwnedBy,
      userIds: [new ObjectID(ADA).toJSON()],
    });

    expect(rebuilt.userIds).toEqual([ADA]);
  });

  test("toString is its JSON, so a table notices when its owners change", () => {
    const first: string = JSON.stringify({
      owners: new OwnedBy({ teamIds: [SRE_TEAM] }),
    });
    const same: string = JSON.stringify({
      owners: new OwnedBy({ teamIds: [SRE_TEAM] }),
    });
    const other: string = JSON.stringify({
      owners: new OwnedBy({ teamIds: [PAYMENTS_TEAM] }),
    });

    expect(first).toBe(same);
    expect(first).not.toBe(other);
    expect(new OwnedBy({ teamIds: [SRE_TEAM] }).toString()).toContain(SRE_TEAM);
  });

  describe("refused before anything is read", () => {
    test.each([OwnedByMatch.AnyOf, OwnedByMatch.NoneOf])(
      "%s with nobody named",
      (match: OwnedByMatch) => {
        const error: Error | undefined = errorOf(() => {
          return new OwnedBy({ match: match, userIds: [], teamIds: [] });
        });

        expect(error).toBeInstanceOf(BadDataException);
        expect(error?.message).toBe(
          `"owners" with match ${match} names at least one person (userIds, or me for the person asking) or team (teamIds, or myTeams for their teams).`,
        );
      },
    );

    test.each([OwnedByMatch.AnyOwner, OwnedByMatch.NoOwner])(
      "%s with people or teams named",
      (match: OwnedByMatch) => {
        for (const owners of [{ userIds: [ADA] }, { teamIds: [SRE_TEAM] }]) {
          const error: Error | undefined = errorOf(() => {
            return new OwnedBy({ match: match, ...owners });
          });

          expect(error).toBeInstanceOf(BadDataException);
          expect(error?.message).toBe(
            `"owners" with match ${match} asks whether a record has owners at all, so it names no people or teams.`,
          );
        }
      },
    );

    test("a match that is none of the four", () => {
      const error: Error | undefined = errorOf(() => {
        return OwnedBy.fromJSON({
          _type: ObjectType.OwnedBy,
          match: "AllOf",
          userIds: [ADA],
        });
      });

      expect(error).toBeInstanceOf(BadDataException);
      expect(error?.message).toBe(
        'Invalid match for "owners" in the query: "AllOf". It is one of AnyOf, NoneOf, AnyOwner, NoOwner.',
      );
    });

    test.each([
      ["not a uuid", "monitor-1"],
      ["empty", ""],
      ["a number", 42],
      ["an object", { _id: ADA }],
      ["a reference a workflow left unresolved", "{{local.variables.teamId}}"],
    ] as Array<[string, unknown]>)(
      "an id that is %s, named in the words every ID filter uses",
      (_case: string, id: unknown) => {
        const error: Error | undefined = errorOf(() => {
          return OwnedBy.fromJSON({
            _type: ObjectType.OwnedBy,
            teamIds: [SRE_TEAM, id as string],
          });
        });

        expect(error).toBeInstanceOf(BadDataException);
        expect(error?.message).toMatch(INVALID_TEAM_ID_MESSAGE);
      },
    );

    test("a list of ids that is no list", () => {
      const error: Error | undefined = errorOf(() => {
        return OwnedBy.fromJSON({
          _type: ObjectType.OwnedBy,
          userIds: ADA,
        });
      });

      expect(error).toBeInstanceOf(BadDataException);
      expect(error?.message).toBe(
        '"userIds" of "owners" in the query is a list of IDs.',
      );
    });

    test("a refused id is repeated only in part, however long it is", () => {
      const error: Error | undefined = errorOf(() => {
        return new OwnedBy({ userIds: ["x".repeat(100000)] });
      });

      expect(error).toBeInstanceOf(BadDataException);
      expect(error!.message.length).toBeLessThan(300);
    });

    test(`more than ${MAX_OWNED_BY_IDS} people and teams together`, () => {
      const ids: Array<string> = Array.from(
        { length: MAX_OWNED_BY_IDS + 1 },
        () => {
          return ObjectID.generate().toString();
        },
      );

      const error: Error | undefined = errorOf(() => {
        return new OwnedBy({
          userIds: ids.slice(0, 600),
          teamIds: ids.slice(600),
        });
      });

      expect(error).toBeInstanceOf(BadDataException);
      expect(error?.message).toBe(
        `"owners" names at most ${MAX_OWNED_BY_IDS} people and teams together.`,
      );

      // Exactly the limit is fine.
      expect(
        new OwnedBy({
          userIds: ids.slice(0, 600),
          teamIds: ids.slice(600, MAX_OWNED_BY_IDS),
        }).teamIds,
      ).toHaveLength(MAX_OWNED_BY_IDS - 600);
    });

    test("JSON of another type", () => {
      expect(
        errorOf(() => {
          return OwnedBy.fromJSON({ _type: ObjectType.Includes, value: [] });
        }),
      ).toBeInstanceOf(BadDataException);
    });
  });
});

/*
 * ME AND MY TEAMS (#12702): the person reading a list, and the teams they are
 * a member of, named as words - kept as words in a saved view or a link, and
 * read for each request by the server (withReader), never by the browser.
 */
describe("OwnedBy - me and myTeams, the person reading and their teams", () => {
  test("names the person reading, their teams, or both, as words", () => {
    const filter: OwnedBy = new OwnedBy({ me: true, myTeams: true });

    expect(filter.match).toBe(OwnedByMatch.AnyOf);
    expect(filter.me).toBe(true);
    expect(filter.myTeams).toBe(true);
    // Nobody by id: who they are is read for each request.
    expect(filter.userIds).toEqual([]);
    expect(filter.teamIds).toEqual([]);
    expect(filter.namesPeople).toBe(true);
    expect(filter.namesTeams).toBe(true);
    expect(filter.isReadForReader).toBe(true);
  });

  test.each([
    [{ me: true }, true, false],
    [{ myTeams: true }, false, true],
    [{ me: true, teamIds: [SRE_TEAM] }, true, true],
    [{ myTeams: true, userIds: [ADA] }, true, true],
    [{ userIds: [ADA] }, true, false],
    [{ teamIds: [SRE_TEAM] }, false, true],
  ] as Array<[JSONObject, boolean, boolean]>)(
    "%j reads people: %s, teams: %s",
    (data: JSONObject, namesPeople: boolean, namesTeams: boolean) => {
      const filter: OwnedBy = new OwnedBy(data);

      expect(filter.namesPeople).toBe(namesPeople);
      expect(filter.namesTeams).toBe(namesTeams);
    },
  );

  test("a filter by ids alone says neither, and is read for nobody", () => {
    const filter: OwnedBy = new OwnedBy({ userIds: [ADA] });

    expect(filter.me).toBe(false);
    expect(filter.myTeams).toBe(false);
    expect(filter.isReadForReader).toBe(false);
    // Nothing to read: the same filter back.
    expect(filter.withReader({ userId: GRACE, teamIds: [SRE_TEAM] })).toBe(
      filter,
    );
    expect(filter.getOwnerUserIds()).toEqual([ADA]);
    expect(filter.getOwnerTeamIds()).toEqual([]);
  });

  test.each([OwnedByMatch.AnyOf, OwnedByMatch.NoneOf])(
    "%s of me alone, or my teams alone, is a filter of its own",
    (match: OwnedByMatch) => {
      expect(new OwnedBy({ match: match, me: true }).match).toBe(match);
      expect(new OwnedBy({ match: match, myTeams: true }).match).toBe(match);
    },
  );

  test("its JSON says me and myTeams only when they are said: a filter by ids reads as it always has", () => {
    expect(new OwnedBy({ userIds: [ADA] }).toJSON()).toEqual({
      _type: ObjectType.OwnedBy,
      match: OwnedByMatch.AnyOf,
      userIds: [ADA],
      teamIds: [],
    });
    expect(new OwnedBy({ me: true, teamIds: [SRE_TEAM] }).toJSON()).toEqual({
      _type: ObjectType.OwnedBy,
      match: OwnedByMatch.AnyOf,
      userIds: [],
      teamIds: [SRE_TEAM],
      me: true,
    });
    expect(
      new OwnedBy({ match: OwnedByMatch.NoneOf, myTeams: true }).toJSON(),
    ).toEqual({
      _type: ObjectType.OwnedBy,
      match: OwnedByMatch.NoneOf,
      userIds: [],
      teamIds: [],
      myTeams: true,
    });
    expect(
      new OwnedBy({ me: false, userIds: [ADA] }).toJSON(),
    ).not.toHaveProperty("me");
  });

  test.each([
    [OwnedByMatch.AnyOf, { me: true }],
    [OwnedByMatch.AnyOf, { myTeams: true }],
    [OwnedByMatch.NoneOf, { me: true, myTeams: true, userIds: [ADA] }],
  ] as Array<[OwnedByMatch, JSONObject]>)(
    "%s %j round trips through the API's JSON as words",
    (match: OwnedByMatch, owners: JSONObject) => {
      const filter: OwnedBy = new OwnedBy({ ...owners, match: match });
      const sent: JSONObject = JSON.parse(
        JSON.stringify(
          JSONFunctions.serialize({ [OWNED_BY_QUERY_KEY]: filter }),
        ),
      ) as JSONObject;
      const rebuilt: OwnedBy = (JSONFunctions.deserialize(sent) as JSONObject)[
        OWNED_BY_QUERY_KEY
      ] as OwnedBy;

      expect(rebuilt).toBeInstanceOf(OwnedBy);
      expect(rebuilt.match).toBe(match);
      expect(rebuilt.me).toBe(Boolean(owners["me"]));
      expect(rebuilt.myTeams).toBe(Boolean(owners["myTeams"]));
      expect(rebuilt.userIds).toEqual(filter.userIds);
      expect(rebuilt.toJSON()).toEqual(filter.toJSON());
    },
  );

  test("toString tells a filter of me from one of my teams, so a table reads again when it changes", () => {
    const me: string = new OwnedBy({ me: true }).toString();
    const myTeams: string = new OwnedBy({ myTeams: true }).toString();
    const both: string = new OwnedBy({ me: true, myTeams: true }).toString();

    expect(new Set([me, myTeams, both]).size).toBe(3);
    expect(new OwnedBy({ me: true }).toString()).toBe(me);
  });

  describe("read for a request (withReader)", () => {
    test("me is the reader, myTeams their teams - each once, beside the ones named", () => {
      const filter: OwnedBy = new OwnedBy({
        me: true,
        myTeams: true,
        userIds: [ADA],
        teamIds: [SRE_TEAM],
      });

      const read: OwnedBy = filter.withReader({
        userId: new ObjectID(GRACE),
        teamIds: [new ObjectID(PAYMENTS_TEAM), SRE_TEAM.toUpperCase()],
      });

      expect(read.getOwnerUserIds()).toEqual([ADA, GRACE]);
      expect(read.getOwnerTeamIds()).toEqual([SRE_TEAM, PAYMENTS_TEAM]);
      // What it names by id, and its words, are as they were.
      expect(read.userIds).toEqual([ADA]);
      expect(read.teamIds).toEqual([SRE_TEAM]);
      expect(read.me).toBe(true);
      expect(read.myTeams).toBe(true);
    });

    test("is a new filter: the one it was read from is read for nobody still", () => {
      const filter: OwnedBy = new OwnedBy({ me: true });
      const read: OwnedBy = filter.withReader({ userId: ADA });

      expect(read).not.toBe(filter);
      expect(read.getOwnerUserIds()).toEqual([ADA]);
      expect(
        errorOf(() => {
          return filter.getOwnerUserIds();
        }),
      ).toBeInstanceOf(BadDataException);
    });

    test("each reader reads their own: one filter, kept once, read for two people", () => {
      const kept: OwnedBy = OwnedBy.fromJSON({
        _type: ObjectType.OwnedBy,
        me: true,
        myTeams: true,
      });

      const forAda: OwnedBy = kept.withReader({
        userId: ADA,
        teamIds: [SRE_TEAM],
      });
      const forGrace: OwnedBy = kept.withReader({
        userId: GRACE,
        teamIds: [PAYMENTS_TEAM],
      });

      expect(forAda.getOwnerUserIds()).toEqual([ADA]);
      expect(forAda.getOwnerTeamIds()).toEqual([SRE_TEAM]);
      expect(forGrace.getOwnerUserIds()).toEqual([GRACE]);
      expect(forGrace.getOwnerTeamIds()).toEqual([PAYMENTS_TEAM]);
    });

    test("read again, for another reader, it is theirs", () => {
      const read: OwnedBy = new OwnedBy({ me: true })
        .withReader({ userId: ADA })
        .withReader({ userId: GRACE });

      expect(read.getOwnerUserIds()).toEqual([GRACE]);
    });

    test("a reader in no team: my teams name no team", () => {
      const read: OwnedBy = new OwnedBy({ myTeams: true }).withReader({
        userId: ADA,
        teamIds: [],
      });

      expect(read.getOwnerTeamIds()).toEqual([]);
      expect(read.getOwnerUserIds()).toEqual([]);
      // It still reads the teams' table: whose teams they are is no matter.
      expect(read.namesTeams).toBe(true);
      expect(read.namesPeople).toBe(false);
    });

    test("only what it says is read: me alone never brings in the reader's teams", () => {
      const read: OwnedBy = new OwnedBy({ me: true }).withReader({
        userId: ADA,
        teamIds: [SRE_TEAM],
      });

      expect(read.getOwnerUserIds()).toEqual([ADA]);
      expect(read.getOwnerTeamIds()).toEqual([]);
    });

    test("its JSON is the words, never who it was read for", () => {
      const read: OwnedBy = new OwnedBy({ me: true, myTeams: true }).withReader(
        { userId: ADA, teamIds: [SRE_TEAM] },
      );

      expect(read.toJSON()).toEqual({
        _type: ObjectType.OwnedBy,
        match: OwnedByMatch.AnyOf,
        userIds: [],
        teamIds: [],
        me: true,
        myTeams: true,
      });
      expect(JSON.stringify(read)).not.toContain(ADA);
      expect(JSON.stringify(read)).not.toContain(SRE_TEAM);

      // Sent again, it is read for nobody until the server reads it.
      const resent: OwnedBy = OwnedBy.fromJSON(read.toJSON());

      expect(
        errorOf(() => {
          return resent.getOwnerUserIds();
        }),
      ).toBeInstanceOf(BadDataException);
    });

    test("ids a caller sends beside the words are no reader: only the server reads one", () => {
      const sent: OwnedBy = OwnedBy.fromJSON({
        _type: ObjectType.OwnedBy,
        me: true,
        _readerUserIds: [GRACE],
        readerUserIds: [GRACE],
        reader: { userId: GRACE },
      });

      expect(
        errorOf(() => {
          return sent.getOwnerUserIds();
        }),
      ).toBeInstanceOf(BadDataException);
      expect(sent.withReader({ userId: ADA }).getOwnerUserIds()).toEqual([ADA]);
    });

    test("me for a request no person makes (an API key) is refused", () => {
      const error: Error | undefined = errorOf(() => {
        return new OwnedBy({ me: true }).withReader({
          userId: undefined,
          teamIds: [],
        });
      });

      expect(error).toBeInstanceOf(BadDataException);
      expect(error?.message).toBe(
        '"owners" with me names the person asking, and this request is not made by a signed-in person (an API key is none). Name the people by their IDs, in userIds.',
      );
    });

    test("my teams for a request with no project's teams is refused, never read as no team", () => {
      for (const teamIds of [undefined, null]) {
        const error: Error | undefined = errorOf(() => {
          return new OwnedBy({ match: OwnedByMatch.NoneOf, myTeams: true })
            .withReader({ userId: ADA, teamIds: teamIds })
            .getOwnerTeamIds();
        });

        expect(error).toBeInstanceOf(BadDataException);
        expect(error?.message).toBe(
          '"owners" with myTeams names the teams the person asking is a member of in the project, and this request has none to read: it is not made by a signed-in person in one project. Name the teams by their IDs, in teamIds.',
        );
      }
    });

    test.each([
      ["me", { me: true }],
      ["myTeams", { myTeams: true }],
    ] as Array<[string, JSONObject]>)(
      "a filter of %s read for nobody is refused, never read as naming nobody",
      (field: string, data: JSONObject) => {
        const filter: OwnedBy = new OwnedBy({
          ...data,
          match: OwnedByMatch.NoneOf,
        });
        const error: Error | undefined = errorOf(() => {
          return field === "me"
            ? filter.getOwnerUserIds()
            : filter.getOwnerTeamIds();
        });

        expect(error).toBeInstanceOf(BadDataException);
        expect(error?.message).toBe(
          `"owners" with ${field} is read for the person asking, and this one was read for nobody.`,
        );
      },
    );
  });

  describe("refused before anything is read", () => {
    test.each([OwnedByMatch.AnyOwner, OwnedByMatch.NoOwner])(
      "%s with me or my teams: it names nobody",
      (match: OwnedByMatch) => {
        for (const owners of [{ me: true }, { myTeams: true }]) {
          const error: Error | undefined = errorOf(() => {
            return new OwnedBy({ match: match, ...owners });
          });

          expect(error).toBeInstanceOf(BadDataException);
          expect(error?.message).toBe(
            `"owners" with match ${match} asks whether a record has owners at all, so it names no people or teams.`,
          );
        }
      },
    );

    test("me and myTeams sent false name nobody", () => {
      expect(
        errorOf(() => {
          return OwnedBy.fromJSON({
            _type: ObjectType.OwnedBy,
            me: false,
            myTeams: false,
          });
        }),
      ).toBeInstanceOf(BadDataException);
    });

    test.each([
      ["me", "yes"],
      ["me", 1],
      ["myTeams", "true"],
      ["myTeams", { value: true }],
      ["myTeams", [SRE_TEAM]],
    ] as Array<[string, unknown]>)(
      "%s that is not true or false (%j)",
      (field: string, value: unknown) => {
        const error: Error | undefined = errorOf(() => {
          return OwnedBy.fromJSON({
            _type: ObjectType.OwnedBy,
            userIds: [ADA],
            [field]: value as string,
          });
        });

        expect(error).toBeInstanceOf(BadDataException);
        expect(error?.message).toMatch(
          new RegExp(
            `^"${field}" of "owners" in the query is true or false, not .+\\.$`,
          ),
        );
      },
    );

    test("me and my teams count against no limit: the reader's teams are theirs", () => {
      const ids: Array<string> = Array.from(
        { length: MAX_OWNED_BY_IDS },
        () => {
          return ObjectID.generate().toString();
        },
      );

      const filter: OwnedBy = new OwnedBy({
        userIds: ids,
        me: true,
        myTeams: true,
      });

      expect(filter.userIds).toHaveLength(MAX_OWNED_BY_IDS);
      expect(
        filter
          .withReader({ userId: ADA, teamIds: [SRE_TEAM] })
          .getOwnerUserIds(),
      ).toHaveLength(MAX_OWNED_BY_IDS + 1);
    });
  });
});
