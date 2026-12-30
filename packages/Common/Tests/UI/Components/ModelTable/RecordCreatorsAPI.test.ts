import { beforeEach, describe, expect, jest, test } from "@jest/globals";
import getJestMockFunction, { MockFunction } from "../../../MockType";

/*
 * THE PEOPLE A LIST'S "CREATED BY" FILTER OFFERS (#22020): the project's
 * own, and whoever left it since, whose records still name them. Driven the
 * way the filter's picker drives it (EntityDropdown), over a server that
 * keeps memberships apart from the list's records.
 */

const mockGetMembers: MockFunction = getJestMockFunction();

jest.mock("../../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (...args: Array<any>) => {
        return mockGetMembers(...args);
      },
    },
  };
});

let mockProjectId: string | null = "00000000-0000-4000-8000-000000000001";

jest.mock("../../../../UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: () => {
        return mockProjectId
          ? {
              toString: () => {
                return mockProjectId;
              },
              isMockProject: true,
            }
          : null;
      },
    },
  };
});

import Monitor from "../../../../Models/DatabaseModels/Monitor";
import TeamMember from "../../../../Models/DatabaseModels/TeamMember";
import User from "../../../../Models/DatabaseModels/User";
import HTTPErrorResponse from "../../../../Types/API/HTTPErrorResponse";
import Includes from "../../../../Types/BaseDatabase/Includes";
import IncludesNoneOrNull from "../../../../Types/BaseDatabase/IncludesNoneOrNull";
import MultiSearch from "../../../../Types/BaseDatabase/MultiSearch";
import Search from "../../../../Types/BaseDatabase/Search";
import Email from "../../../../Types/Email";
import ExceptionCode from "../../../../Types/Exception/ExceptionCode";
import Name from "../../../../Types/Name";
import ObjectID from "../../../../Types/ObjectID";
import { withSearch } from "../../../../UI/Components/EntityDropdown/EntityDropdownQuery";
import RecordCreatorsAPI, {
  CREATOR_SEARCH_LIMIT,
  MEMBERSHIP_SEARCH_LIMIT,
} from "../../../../UI/Components/ModelTable/RecordCreatorsAPI";
import ModelAPI from "../../../../UI/Utils/ModelAPI/ModelAPI";

type Person = { id: string; name: string; email: string };

const ADA: Person = {
  id: "11111111-1111-4111-8111-111111111111",
  name: "Ada Lovelace",
  email: "ada@example.com",
};
// Never typed a name: called by their email everywhere.
const GRACE: Person = {
  id: "22222222-2222-4222-8222-222222222222",
  name: "",
  email: "grace@example.com",
};
// Left the project; two monitors still say they made them.
const KATHERINE: Person = {
  id: "33333333-3333-4333-8333-333333333333",
  name: "Katherine Johnson",
  email: "katherine@example.com",
};
const NOBODY: string = "99999999-9999-4999-8999-999999999999";

const toUser: (person: Person) => User = (person: Person): User => {
  const user: User = new User();
  user._id = person.id;
  user.email = new Email(person.email);

  if (person.name) {
    user.name = new Name(person.name);
  }

  return user;
};

const membershipOf: (person: Person) => TeamMember = (
  person: Person,
): TeamMember => {
  const member: TeamMember = new TeamMember();
  member.user = toUser(person);
  return member;
};

const monitorOf: (person: Person | null) => Monitor = (
  person: Person | null,
): Monitor => {
  const monitor: Monitor = new Monitor();

  if (person) {
    Object.assign(monitor, { createdByUser: toUser(person) });
  }

  return monitor;
};

type Read = {
  modelType: unknown;
  query: Record<string, unknown>;
  select: Record<string, unknown>;
  limit: number;
};

const mockGetRecords: MockFunction = getJestMockFunction();

const answer: (data: Array<unknown>) => () => Promise<unknown> = (
  data: Array<unknown>,
): (() => Promise<unknown>) => {
  return async (): Promise<unknown> => {
    return { data: data, count: data.length, skip: 0, limit: 10 };
  };
};

const refuse: () => Promise<never> = async (): Promise<never> => {
  throw new HTTPErrorResponse(
    ExceptionCode.NotAuthorizedException,
    { message: "You do not have permission to read this." },
    {},
  );
};

const fail: () => Promise<never> = async (): Promise<never> => {
  throw new HTTPErrorResponse(504, { message: "Gateway Timeout" }, {});
};

const peopleAPI: typeof ModelAPI = new RecordCreatorsAPI({
  modelType: Monitor,
  recordsAPI: {
    getList: (...args: Array<unknown>): unknown => {
      return mockGetRecords(...args);
    },
  } as unknown as typeof ModelAPI,
}).toModelAPI();

// As the picker asks (EntityDropdown): the names, and whether there are more.
const ask: (
  query: Record<string, unknown>,
  limit?: number,
) => Promise<{ people: Array<string>; count: number }> = async (
  query: Record<string, unknown>,
  limit: number = 50,
): Promise<{ people: Array<string>; count: number }> => {
  const result: { data: Array<User>; count: number } = (await (
    peopleAPI.getList as unknown as (data: unknown) => Promise<unknown>
  )({
    modelType: User,
    query: query,
    select: { _id: true, name: true, email: true },
    limit: limit,
    skip: 0,
    sort: {},
  })) as { data: Array<User>; count: number };

  return {
    people: result.data.map((user: User): string => {
      return [
        user._id,
        user.name?.toString(),
        user.email?.toString() || "no email beside it",
      ].join(" | ");
    }),
    count: result.count,
  };
};

const line: (person: Person) => string = (person: Person): string => {
  return [
    person.id,
    person.name || person.email,
    person.name ? person.email : "no email beside it",
  ].join(" | ");
};

const recordReads: () => Array<Read> = (): Array<Read> => {
  return mockGetRecords.mock.calls.map((call: Array<unknown>): Read => {
    return call[0] as Read;
  });
};

beforeEach(() => {
  mockProjectId = "00000000-0000-4000-8000-000000000001";
  mockGetMembers.mockReset();
  mockGetRecords.mockReset();
  mockGetMembers.mockImplementation(
    answer([membershipOf(ADA), membershipOf(GRACE)]),
  );
  mockGetRecords.mockImplementation(answer([]));
});

describe("the people the filter's picker opens on", () => {
  test("are the project's, each once, whoever has no name by their email", async () => {
    mockGetMembers.mockImplementation(
      // Ada is in two teams.
      answer([membershipOf(ADA), membershipOf(GRACE), membershipOf(ADA)]),
    );

    expect((await ask({})).people).toEqual([line(ADA), line(GRACE)]);
    expect(
      (mockGetMembers.mock.calls[0]![0] as Read).limit,
    ).toBeGreaterThanOrEqual(MEMBERSHIP_SEARCH_LIMIT);
  });

  test("no record of the list is read for it: that would be a slow way to open a picker", async () => {
    await ask({});

    expect(mockGetRecords).not.toHaveBeenCalled();
  });

  test("more than the picker shows are cut to its page, and it is told how many there are", async () => {
    expect(await ask({}, 1)).toEqual({ people: [line(ADA)], count: 2 });
  });
});

describe("the people a name typed in the picker finds", () => {
  test("are the project's and the ones who left it, found on the list's own records", async () => {
    mockGetMembers.mockImplementation(answer([membershipOf(ADA)]));
    mockGetRecords.mockImplementation(
      // Two of the records found are the same person's.
      answer([monitorOf(KATHERINE), monitorOf(KATHERINE), monitorOf(null)]),
    );

    expect((await ask({ name: new Search("a") })).people).toEqual([
      line(ADA),
      line(KATHERINE),
    ]);

    const [read] = recordReads();

    expect(read?.modelType).toBe(Monitor);
    expect(read?.limit).toBe(CREATOR_SEARCH_LIMIT);
    // By name, and never a member again: they fill the page otherwise.
    expect(read?.query).toEqual({
      createdByUser: { name: new Search("a") },
      createdByUserId: new IncludesNoneOrNull([ADA.id]),
    });
    // What the record itself shows of its creator, and no more.
    expect(read?.select).toEqual({
      _id: true,
      createdByUser: { _id: true, name: true, email: true },
    });
  });

  test("a search over several of the picker's fields is one text too", async () => {
    await ask({
      name: new MultiSearch({ fields: ["name", "email"], value: " kath " }),
    });

    expect(recordReads()[0]?.query["createdByUser"]).toEqual({
      name: new Search("kath"),
    });
  });

  test("whoever holds every typed word, in any order, among those who left too", async () => {
    // Left as well, and holds one of the two words.
    const kateJohnson: Person = {
      id: "44444444-4444-4444-8444-444444444444",
      name: "Kate Johnson",
      email: "kate@example.com",
    };

    mockGetMembers.mockImplementation(answer([]));
    mockGetRecords.mockImplementation(async (read: Read): Promise<unknown> => {
      const search: Search<string> = (
        read.query["createdByUser"] as Record<string, Search<string>>
      )["name"]!;

      return await answer(
        [KATHERINE, kateJohnson]
          .filter((person: Person): boolean => {
            return person.name
              .toLowerCase()
              .includes(search.value.toLowerCase());
          })
          .map(monitorOf),
      )();
    });

    // A condition for each word, as the picker sends them.
    expect((await ask(withSearch({}, "name", "johnson kath"))).people).toEqual([
      line(KATHERINE),
    ]);
    expect((await ask(withSearch({}, "name", "johnson"))).people).toEqual([
      line(KATHERINE),
      line(kateJohnson),
    ]);
  });

  test("an email is looked for among emails", async () => {
    mockGetMembers.mockImplementation(answer([]));

    await ask({ name: new Search("katherine@") });

    expect(recordReads()[0]?.query).toEqual({
      createdByUser: { email: new Search("katherine@") },
    });
  });

  test("a reader who may not read the project's people still finds a creator the list names", async () => {
    mockGetMembers.mockImplementation(refuse);
    mockGetRecords.mockImplementation(answer([monitorOf(KATHERINE)]));

    expect((await ask({ name: new Search("kath") })).people).toEqual([
      line(KATHERINE),
    ]);
  });

  test("a list whose creators the reader may not read finds the project's people alone", async () => {
    mockGetMembers.mockImplementation(answer([membershipOf(ADA)]));
    mockGetRecords.mockImplementation(refuse);

    expect((await ask({ name: new Search("ada") })).people).toEqual([
      line(ADA),
    ]);
  });

  test("a search of a long list that ran out of time leaves the project's people on offer", async () => {
    mockGetMembers.mockImplementation(answer([membershipOf(ADA)]));
    mockGetRecords.mockImplementation(fail);

    expect((await ask({ name: new Search("ada") })).people).toEqual([
      line(ADA),
    ]);
  });
});

describe("the names of the people the filter holds", () => {
  test("are read off their memberships, and off a record for whoever left", async () => {
    mockGetMembers.mockImplementation(answer([membershipOf(ADA)]));
    mockGetRecords.mockImplementation(answer([monitorOf(KATHERINE)]));

    expect(
      (
        await ask({
          _id: new Includes([new ObjectID(ADA.id), new ObjectID(KATHERINE.id)]),
        })
      ).people,
    ).toEqual([line(ADA), line(KATHERINE)]);

    // One record is enough to be named by.
    expect(
      recordReads().map((read: Read): unknown => {
        return [read.query, read.limit];
      }),
    ).toEqual([[{ createdByUserId: new ObjectID(KATHERINE.id) }, 1]]);
  });

  test("somebody no record names is not found, so the picker says their value is gone", async () => {
    mockGetMembers.mockImplementation(answer([]));

    expect(
      (await ask({ _id: new Includes([new ObjectID(NOBODY)]) })).people,
    ).toEqual([]);
  });

  test("somebody whose name could not be read is not said to be gone", async () => {
    mockGetMembers.mockImplementation(answer([]));
    mockGetRecords.mockImplementation(fail);

    await expect(
      ask({ _id: new Includes([new ObjectID(KATHERINE.id)]) }),
    ).rejects.toBeInstanceOf(HTTPErrorResponse);

    mockGetMembers.mockImplementation(fail);
    mockGetRecords.mockImplementation(answer([]));

    await expect(
      ask({ _id: new Includes([new ObjectID(ADA.id)]) }),
    ).rejects.toBeInstanceOf(HTTPErrorResponse);
  });

  test("an id written in capitals is the same person", async () => {
    mockGetMembers.mockImplementation(answer([membershipOf(ADA)]));

    await ask({ _id: new Includes([ADA.id.toUpperCase()]) });

    expect(mockGetRecords).not.toHaveBeenCalled();
  });
});

test("outside a project there is nobody to offer, and nothing is asked for them", async () => {
  mockProjectId = null;

  expect((await ask({})).people).toEqual([]);
  expect(mockGetMembers).not.toHaveBeenCalled();
});
