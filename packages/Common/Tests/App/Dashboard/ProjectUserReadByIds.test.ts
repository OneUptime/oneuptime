import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import { SpyInstance } from "jest-mock";
import ProjectUser from "../../../../App/FeatureSet/Dashboard/src/Utils/ProjectUser";
import TeamMember from "../../../Models/DatabaseModels/TeamMember";
import User from "../../../Models/DatabaseModels/User";
import Includes from "../../../Types/BaseDatabase/Includes";
import { LIMIT_PER_PROJECT } from "../../../Types/Database/LimitMax";
import Email from "../../../Types/Email";
import Name from "../../../Types/Name";
import ObjectID from "../../../Types/ObjectID";
import ModelAPI, { ListResult } from "../../../UI/Utils/ModelAPI/ModelAPI";
import { getJestSpyOn } from "../../Spy";

/*
 * THE PEOPLE A RECORD NAMES BY ID, READ FOR ANY MEMBER OF THE PROJECT
 * (#13790).
 *
 * A monitor's criteria, a runbook run's steps and a create form's review
 * name people by their ids. Read from the User model, they are refused for
 * all but a master admin: a User is readable only by that user, and a list
 * that names anyone else is refused whole ("You do not have permission to
 * access another user's User"). ProjectUser.readProjectUsersByIds reads
 * them through their memberships of the project instead - TeamMember, the
 * project-scoped link to User every member may list - and so reads only the
 * project's own people. These tests pin what it asks and what it answers.
 */

const PROJECT_ID: string = "3b1d7c2e-5f4a-4e6b-9c8d-7a6f5e4d3c2b";

const BEN_ID: string = "55555555-5555-4555-8555-000000000001";
const OLGA_ID: string = "55555555-5555-4555-8555-000000000002";
const GONE_ID: string = "55555555-5555-4555-8555-0000000000ff";

const USER_MODEL_REFUSAL: string =
  "You do not have permission to access another user's User.";

type ListOptions = Parameters<typeof ModelAPI.getList<TeamMember>>[0];

interface Member {
  userId: string;
  name: string;
  // How many of the project's teams they are in.
  teams: number;
}

const MEMBERS: Array<Member> = [
  { userId: BEN_ID, name: "Ben Builder", teams: 3 },
  { userId: OLGA_ID, name: "Olga Owner", teams: 1 },
];

let getList: SpyInstance<typeof ModelAPI.getList>;
let requests: Array<ListOptions>;

// Every membership of the people asked for, as the server lists them.
function membershipsOf(userIds: Array<string>): Array<TeamMember> {
  return MEMBERS.filter((member: Member): boolean => {
    return userIds.includes(member.userId);
  }).flatMap((member: Member): Array<TeamMember> => {
    return Array.from({ length: member.teams }, (): TeamMember => {
      const user: User = new User();
      user._id = member.userId;
      user.name = new Name(member.name);
      user.email = new Email(`${member.name.split(" ")[0]}@example.com`);

      const teamMember: TeamMember = new TeamMember();
      teamMember._id = ObjectID.generate().toString();
      teamMember.user = user;
      return teamMember;
    });
  });
}

function askedIds(request: ListOptions): Array<string> {
  const userId: unknown = (request.query as Record<string, unknown>)[
    "userId"
  ];

  return (userId as Includes).values.map((value: unknown): string => {
    return String(value);
  });
}

beforeEach(() => {
  requests = [];
  getList = getJestSpyOn(ModelAPI, "getList").mockImplementation((async (
    options: ListOptions,
  ): Promise<ListResult<TeamMember>> => {
    requests.push(options);

    if ((options.modelType as unknown) === User) {
      throw new Error(USER_MODEL_REFUSAL);
    }

    const data: Array<TeamMember> = membershipsOf(askedIds(options));

    return { data: data, count: data.length, skip: 0, limit: options.limit };
  }) as never) as unknown as SpyInstance<typeof ModelAPI.getList>;
});

afterEach(() => {
  getList.mockRestore();
});

function namesOf(users: Array<User>): Array<string> {
  return users
    .map((user: User): string => {
      return user.name?.toString() || "";
    })
    .sort();
}

describe("ProjectUser.readProjectUsersByIds", () => {
  test("reads the people through their memberships of the project, for exactly their ids - never the User model", async () => {
    const users: Array<User> = await ProjectUser.readProjectUsersByIds({
      projectId: new ObjectID(PROJECT_ID),
      userIds: [BEN_ID, OLGA_ID],
    });

    expect(namesOf(users)).toEqual(["Ben Builder", "Olga Owner"]);
    expect(requests).toHaveLength(1);

    const request: ListOptions = requests[0]!;
    const query: Record<string, unknown> = request.query as Record<
      string,
      unknown
    >;

    expect(request.modelType).toBe(TeamMember);
    expect(String(query["projectId"])).toBe(PROJECT_ID);
    expect(query["userId"]).toBeInstanceOf(Includes);
    expect(askedIds(request).sort()).toEqual([BEN_ID, OLGA_ID].sort());
  });

  test("selects of each person only their id, name, email and picture", async () => {
    await ProjectUser.readProjectUsersByIds({
      projectId: new ObjectID(PROJECT_ID),
      userIds: [BEN_ID],
    });

    expect(requests[0]!.select).toEqual({
      _id: true,
      user: {
        _id: true,
        name: true,
        email: true,
        profilePictureId: true,
      },
    });
  });

  test("names a person in several of the project's teams once", async () => {
    const users: Array<User> = await ProjectUser.readProjectUsersByIds({
      projectId: new ObjectID(PROJECT_ID),
      userIds: [BEN_ID],
    });

    expect(namesOf(users)).toEqual(["Ben Builder"]);
  });

  test("an id no membership of the project answers names nobody", async () => {
    const users: Array<User> = await ProjectUser.readProjectUsersByIds({
      projectId: new ObjectID(PROJECT_ID),
      userIds: [GONE_ID, OLGA_ID],
    });

    expect(namesOf(users)).toEqual(["Olga Owner"]);
  });

  test("asks for each id once, whatever its case, and leaves out what is no id", async () => {
    await ProjectUser.readProjectUsersByIds({
      projectId: new ObjectID(PROJECT_ID),
      userIds: [
        BEN_ID.toUpperCase(),
        BEN_ID,
        new ObjectID(BEN_ID),
        "not-an-id",
        "  ",
        OLGA_ID,
      ],
    });

    expect(askedIds(requests[0]!).sort()).toEqual([BEN_ID, OLGA_ID].sort());
  });

  test("asks nothing when the record names nobody", async () => {
    const users: Array<User> = await ProjectUser.readProjectUsersByIds({
      projectId: new ObjectID(PROJECT_ID),
      userIds: [],
    });

    expect(users).toEqual([]);
    expect(getList).not.toHaveBeenCalled();
  });

  test("asks a page of people at a time, so their memberships always fit in a read", async () => {
    const many: Array<string> = Array.from(
      { length: 250 },
      (_value: unknown, index: number): string => {
        return `55555555-5555-4555-8555-${String(index).padStart(12, "0")}`;
      },
    );

    await ProjectUser.readProjectUsersByIds({
      projectId: new ObjectID(PROJECT_ID),
      userIds: many,
    });

    expect(
      requests.map((request: ListOptions): number => {
        return askedIds(request).length;
      }),
    ).toEqual([
      ProjectUser.USERS_BY_ID_PAGE_SIZE,
      ProjectUser.USERS_BY_ID_PAGE_SIZE,
      250 - 2 * ProjectUser.USERS_BY_ID_PAGE_SIZE,
    ]);

    for (const request of requests) {
      expect(request.limit).toBe(LIMIT_PER_PROJECT);
      expect(request.modelType).toBe(TeamMember);
    }

    // Every id once, across the pages.
    expect(
      requests.flatMap(askedIds).sort((a: string, b: string): number => {
        return a.localeCompare(b);
      }),
    ).toEqual(
      [...many].sort((a: string, b: string): number => {
        return a.localeCompare(b);
      }),
    );
  });

  test("a refused read is the caller's to say", async () => {
    getList.mockImplementation((async (): Promise<never> => {
      throw new Error("Could not reach the server right now.");
    }) as never);

    await expect(
      ProjectUser.readProjectUsersByIds({
        projectId: new ObjectID(PROJECT_ID),
        userIds: [BEN_ID],
      }),
    ).rejects.toThrow("Could not reach the server right now.");
  });
});
