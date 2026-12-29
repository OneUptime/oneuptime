import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import { SpyInstance } from "jest-mock";
import ProjectUser, {
  ProjectUserResult,
} from "../../../../App/FeatureSet/Dashboard/src/Utils/ProjectUser";
import TeamMember from "../../../Models/DatabaseModels/TeamMember";
import User from "../../../Models/DatabaseModels/User";
import Search from "../../../Types/BaseDatabase/Search";
import Email from "../../../Types/Email";
import Name from "../../../Types/Name";
import ObjectID from "../../../Types/ObjectID";
import ModelAPI, { ListResult } from "../../../UI/Utils/ModelAPI/ModelAPI";
import { getJestSpyOn } from "../../Spy";

/*
 * The search of the "Add user" dialog of a schedule's layer. It is the
 * people picker's own (#14304), so a person is found by the same words
 * wherever they are picked; the dialog keeps the name and the email apart,
 * as it draws them on two lines.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "3b1d7c2e-5f4a-4e6b-9c8d-7a6f5e4d3c2b",
);

type ListOptions = Parameters<typeof ModelAPI.getList<TeamMember>>[0];

interface Person {
  id: string;
  name?: string;
  email: string;
}

const ANA: Person = {
  id: "55555555-5555-4555-8555-000000000001",
  name: "Ana Maria Silva",
  email: "ana@acme.example",
};
const NAMELESS: Person = {
  id: "55555555-5555-4555-8555-000000000002",
  email: "silva.ana@acme.example",
};
const BEN: Person = {
  id: "55555555-5555-4555-8555-000000000003",
  name: "Ben Silva",
  email: "ben@acme.example",
};

let getList: SpyInstance<typeof ModelAPI.getList>;
let requests: Array<ListOptions>;

beforeEach(() => {
  requests = [];
  getList = getJestSpyOn(ModelAPI, "getList") as unknown as SpyInstance<
    typeof ModelAPI.getList
  >;
  getList.mockImplementation((async (
    request: ListOptions,
  ): Promise<ListResult<TeamMember>> => {
    requests.push(request);

    /*
     * As the server answers: the memberships of the people whose name, or
     * whose email, holds the text as one piece. Ana is in two teams.
     */
    const asked: { name?: Search<string>; email?: Search<string> } =
      (request.query as { user?: Record<string, Search<string>> }).user || {};
    const data: Array<TeamMember> = [ANA, NAMELESS, BEN, ANA]
      .filter((person: Person): boolean => {
        return (["name", "email"] as const).every(
          (column: "name" | "email"): boolean => {
            const text: string = asked[column]?.toString().toLowerCase() || "";
            return (person[column] || "").toLowerCase().includes(text);
          },
        );
      })
      .slice(0, Number(request.limit))
      .map((person: Person): TeamMember => {
        const user: User = new User();
        user._id = person.id;
        user.email = new Email(person.email);

        if (person.name) {
          user.name = new Name(person.name);
        }

        const member: TeamMember = new TeamMember();
        member.user = user;
        return member;
      });

    return { data, count: data.length, skip: 0, limit: data.length };
  }) as unknown as typeof ModelAPI.getList);
});

afterEach(() => {
  getList.mockRestore();
});

function idsOf(people: Array<ProjectUserResult>): Array<string> {
  return people.map((person: ProjectUserResult): string => {
    return person.userId;
  });
}

describe("searchProjectUsers", () => {
  test("answers each person once, the name and the email apart", async () => {
    expect(await ProjectUser.searchProjectUsers(PROJECT_ID, "")).toEqual([
      { userId: ANA.id, name: ANA.name, email: ANA.email },
      { userId: BEN.id, name: BEN.name, email: BEN.email },
      // Without a name: the dialog draws the email alone, and once.
      { userId: NAMELESS.id, name: "", email: NAMELESS.email },
    ]);

    for (const request of requests) {
      expect(String((request.query as { projectId: ObjectID }).projectId)).toBe(
        PROJECT_ID.toString(),
      );
    }
  });

  test("finds a person by the words of their name and email, in any order", async () => {
    expect(
      idsOf(await ProjectUser.searchProjectUsers(PROJECT_ID, "silva ana")),
    ).toEqual([ANA.id, NAMELESS.id]);

    expect(
      idsOf(await ProjectUser.searchProjectUsers(PROJECT_ID, "acme ben")),
    ).toEqual([BEN.id]);

    expect(await ProjectUser.searchProjectUsers(PROJECT_ID, "ana ben")).toEqual(
      [],
    );
  });

  test("reads no further than it is asked to", async () => {
    expect(
      idsOf(await ProjectUser.searchProjectUsers(PROJECT_ID, "silva", 1)),
    ).toEqual([ANA.id, NAMELESS.id]);
    expect(
      requests.map((request: ListOptions): number => {
        return Number(request.limit);
      }),
    ).toEqual([1, 1]);
  });
});
