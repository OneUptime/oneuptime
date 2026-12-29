import { beforeEach, describe, expect, jest, test } from "@jest/globals";
import getJestMockFunction, { MockFunction } from "../../../MockType";

/*
 * EVERY KIND IS FOUND BY THE WORDS OF ITS NAME, IN ANY ORDER (#14304).
 *
 * "alpha primary" in Add responder found neither "Alpha Service - Team X -
 * Primary" nor anything else: the server looks for what it is sent as one
 * piece of text. A schedule, a policy and a team are asked for word by word.
 * A person cannot be: their name is read through their team membership, and a
 * query through a relation holds one condition a column. So the longest word
 * is asked for, and who does not hold the others is left out here.
 */

const getListMock: MockFunction = getJestMockFunction();

jest.mock("../../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (...args: Array<any>) => {
        return getListMock(...args);
      },
    },
  };
});

import OnCallDutyPolicySchedule from "../../../../Models/DatabaseModels/OnCallDutyPolicySchedule";
import TeamMember from "../../../../Models/DatabaseModels/TeamMember";
import User from "../../../../Models/DatabaseModels/User";
import Includes from "../../../../Types/BaseDatabase/Includes";
import MultiSearch from "../../../../Types/BaseDatabase/MultiSearch";
import Search from "../../../../Types/BaseDatabase/Search";
import Email from "../../../../Types/Email";
import Name from "../../../../Types/Name";
import ObjectID from "../../../../Types/ObjectID";
import {
  getPeoplePickerKindDefinition,
  PEOPLE_PICKER_WORD_SEARCH_LIMIT,
} from "../../../../UI/Components/PeoplePicker/PeoplePickerKinds";
import {
  PeoplePickerKind,
  PeoplePickerOption,
} from "../../../../UI/Components/PeoplePicker/PeoplePickerTypes";

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);

interface Request {
  modelType: unknown;
  query: Record<string, unknown>;
  limit: number;
}

function requests(): Array<Request> {
  return getListMock.mock.calls.map((call: Array<unknown>): Request => {
    return call[0] as Request;
  });
}

function listResult(data: Array<unknown>): {
  data: Array<unknown>;
  count: number;
  skip: number;
  limit: number;
} {
  return { data, count: data.length, skip: 0, limit: data.length };
}

async function search(
  kind: PeoplePickerKind,
  searchText: string,
  limit: number = 25,
): Promise<Array<string>> {
  const options: Array<PeoplePickerOption> =
    await getPeoplePickerKindDefinition(kind).search({
      projectId: PROJECT_ID,
      searchText,
      limit,
    });

  return options.map((option: PeoplePickerOption): string => {
    return option.name;
  });
}

beforeEach(() => {
  getListMock.mockReset();
  getListMock.mockResolvedValue(listResult([]));
});

describe("a schedule, its next in rotation, a policy and a team", () => {
  test.each([
    [PeoplePickerKind.OnCallSchedule],
    [PeoplePickerKind.OnCallScheduleNextInRotation],
    [PeoplePickerKind.OnCallPolicy],
    [PeoplePickerKind.Team],
  ])(
    "%s: every word is asked for, in one request",
    async (kind: PeoplePickerKind) => {
      await search(kind, " alpha - primary ");

      expect(requests()).toHaveLength(1);

      const query: Record<string, unknown> = requests()[0]!.query;
      const conditions: Array<unknown> = Object.values(query);

      expect(query["projectId"]).toBe(PROJECT_ID);
      expect(query["name"]).toEqual(new Search("alpha"));
      expect(conditions).toContainEqual(
        new MultiSearch({ fields: ["name"], value: "primary" }),
      );
      // The dash is no word: "Alpha (Primary)" is found too.
      expect(JSON.stringify(conditions)).not.toContain('"-"');
    },
  );

  test("one word is asked for as it always was", async () => {
    await search(PeoplePickerKind.Team, " data ");

    expect(requests()[0]!.query).toEqual({
      projectId: PROJECT_ID,
      name: new Search("data"),
    });
  });

  test("a policy that is archived stays out, whatever is typed", async () => {
    await search(PeoplePickerKind.OnCallPolicy, "alpha primary");

    expect(requests()[0]!.query["isArchived"]).toBe(false);
  });

  test("what the server finds is listed as it answers", async () => {
    const schedule: OnCallDutyPolicySchedule = new OnCallDutyPolicySchedule();
    schedule._id = "s1";
    schedule.name = "Alpha Service - Team X - Primary";
    getListMock.mockResolvedValue(listResult([schedule]));

    expect(
      await search(PeoplePickerKind.OnCallSchedule, "primary alpha"),
    ).toEqual(["Alpha Service - Team X - Primary"]);
  });
});

describe("a person", () => {
  interface Person {
    name?: string;
    email: string;
    teams?: number;
  }

  /*
   * The project's memberships, answered as the server does: "contains" on
   * the name or on the email, a page at a time, somebody once for each team.
   */
  const serve: (people: Array<Person>) => void = (
    people: Array<Person>,
  ): void => {
    const members: Array<TeamMember> = people.flatMap(
      (person: Person): Array<TeamMember> => {
        const user: User = new User();
        user._id = person.email;
        user.email = new Email(person.email);

        if (person.name) {
          user.name = new Name(person.name);
        }

        return Array.from({ length: person.teams || 1 }, (): TeamMember => {
          const member: TeamMember = new TeamMember();
          member.user = user;
          return member;
        });
      },
    );

    getListMock.mockImplementation(
      async (request: Request): Promise<unknown> => {
        const wanted: Record<string, Search<string>> = (request.query["user"] ||
          {}) as Record<string, Search<string>>;

        return listResult(
          members
            .filter((member: TeamMember): boolean => {
              return Object.entries(wanted).every(
                ([column, text]: [string, Search<string>]): boolean => {
                  return String(
                    (member.user as unknown as Record<string, unknown>)[
                      column
                    ] || "",
                  )
                    .toLowerCase()
                    .includes(text.toString().toLowerCase());
                },
              );
            })
            .slice(0, request.limit),
        );
      },
    );
  };

  test("is found by first and last name in any order", async () => {
    serve([
      { name: "Dana Kim", email: "dana.kim@example.com" },
      { name: "Dana Reyes", email: "dana.reyes@example.com" },
      { name: "Ari Kim", email: "ari@example.com" },
    ]);

    expect(await search(PeoplePickerKind.User, "kim dana")).toEqual([
      "Dana Kim",
    ]);
  });

  test("is found by a word of the name and one of the email", async () => {
    serve([
      { name: "Dana Kim", email: "dk@acme.example" },
      { name: "Dana Reyes", email: "dr@globex.example" },
    ]);

    expect(await search(PeoplePickerKind.User, "acme dana")).toEqual([
      "Dana Kim",
    ]);
  });

  test("without a name is found by the words of their email", async () => {
    serve([
      { email: "new.starter@acme.example" },
      { email: "old.starter@acme.example" },
    ]);

    expect(await search(PeoplePickerKind.User, "starter new")).toEqual([
      "new.starter@acme.example",
    ]);
  });

  test("who is found is sorted by name, whichever word found them", async () => {
    serve([
      { name: "Kim, Dana", email: "b@example.com" },
      { name: "Dana Kim", email: "a@example.com" },
    ]);

    expect(await search(PeoplePickerKind.User, "dana kim")).toEqual([
      "Dana Kim",
      "Kim, Dana",
    ]);
  });

  test("the word asked for is read past a page: somebody in many teams does not hide the next", async () => {
    serve([
      { name: "Dana Alvarez", email: "alvarez@example.com", teams: 30 },
      { name: "Dana Kim", email: "kim@example.com" },
    ]);

    expect(await search(PeoplePickerKind.User, "kim dana")).toEqual([
      "Dana Kim",
    ]);
    // The word for a longer page, the text as it is typed for the list's own.
    expect(
      requests().map((request: Request): number => {
        return request.limit;
      }),
    ).toEqual([
      PEOPLE_PICKER_WORD_SEARCH_LIMIT,
      PEOPLE_PICKER_WORD_SEARCH_LIMIT,
      25,
      25,
    ]);
  });

  test("a list that asks for more people still gets as many", async () => {
    serve([]);

    await search(PeoplePickerKind.User, "kim dana", 500);

    expect(requests()[0]!.limit).toBe(500);
  });

  test("one word is asked for in the name and in the email, as it always was", async () => {
    await search(PeoplePickerKind.User, " ada ");

    expect(
      requests().map((request: Request): unknown => {
        return [request.query, request.limit];
      }),
    ).toEqual([
      [{ projectId: PROJECT_ID, user: { name: new Search("ada") } }, 25],
      [{ projectId: PROJECT_ID, user: { email: new Search("ada") } }, 25],
    ]);
  });

  test("kept to some teams, stays in them whichever way they are asked for", async () => {
    await getPeoplePickerKindDefinition(PeoplePickerKind.User).search({
      projectId: PROJECT_ID,
      searchText: "kim dana",
      limit: 25,
      onlyMembersOfTeamIds: ["t1"],
    });

    expect(requests()).toHaveLength(4);

    for (const request of requests()) {
      expect(request.query["teamId"]).toEqual(new Includes(["t1"]));
      expect(request.query["hasAcceptedInvitation"]).toBe(true);
    }
  });
});
