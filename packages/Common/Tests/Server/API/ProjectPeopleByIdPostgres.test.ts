import { mockRouter } from "./Helpers";
import PostgresListRouteHarness, {
  ListedPage,
  ListRequest,
} from "./PostgresListRouteHarness";
import TeamMemberAPI from "../../../Server/API/TeamMemberAPI";
import UserAPI from "../../../Server/API/UserAPI";
import TeamMember from "../../../Models/DatabaseModels/TeamMember";
import User from "../../../Models/DatabaseModels/User";
import Includes from "../../../Types/BaseDatabase/Includes";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import ProjectUser from "../../../../App/FeatureSet/Dashboard/src/Utils/ProjectUser";
import {
  afterAll,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * THE PEOPLE A RECORD NAMES BY ID, READ BY A MEMBER WHO IS NOT A MASTER
 * ADMIN, THROUGH THE REAL SERVER (#13790).
 *
 * A monitor's Criteria page read the owners and incident-role people its
 * criteria name from the User model, by their ids: POST /user/get-list with
 * `_id` in a list. A User is readable only by its own person - for anyone
 * but a master admin the server keeps a read of User to the reader's own
 * row, and refuses one that names anybody else (TenantPermission) - so an
 * owner of the project signed in through SSO read "You do not have
 * permission to access another user's User." where the criteria should be.
 *
 * The page reads them through their memberships of the project
 * (ProjectUser.readProjectUsersByIds): TeamMember, the project-scoped link
 * to User every member may list. The server is unchanged, and this suite
 * holds it to that: the User route still refuses a list of anybody else, and
 * the memberships answer only the project the request is in - never another
 * project's people, never to someone outside the project, never an invited
 * person's own profile before they join, and of each person only their
 * name, address and picture.
 *
 * Each read goes through the list routes, on migrated Postgres
 * (PostgresListRouteHarness). Opt in with RUN_POSTGRES_PICKER_SEARCH_TESTS=true
 * (see the harness).
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_PICKER_SEARCH_TESTS"] === "true"
    ? describe
    : describe.skip;

jest.mock("../../../Server/EnvironmentConfig", () => {
  return {
    ...(jest.requireActual("../../../Server/EnvironmentConfig") as Record<
      string,
      unknown
    >),
    IsBillingEnabled: false,
  };
});

jest.mock("../../../Server/Utils/Express", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "../../../Server/Utils/Express",
  ) as Record<string, unknown>;

  return {
    ...actual,
    __esModule: true,
    default: {
      ...((actual["default"] as Record<string, unknown>) || {}),
      getRouter: () => {
        return mockRouter;
      },
    },
    getRouter: () => {
      return mockRouter;
    },
  };
});

jest.mock("../../../Server/Utils/Response", () => {
  return {
    __esModule: true,
    default: {
      sendEntityResponse: jest.fn(),
      sendEntityArrayResponse: jest.fn(),
      sendJsonObjectResponse: jest.fn(),
      sendEmptySuccessResponse: jest.fn(),
      sendErrorResponse: jest.fn(),
      setNoCacheHeaders: jest.fn(),
    },
  };
});

// The data source is the harness's; the app's own needs no migrations.
jest.mock("../../../Server/Infrastructure/Postgres/DataSourceOptions", () => {
  return {};
});

// What the server says to anyone but a master admin who lists another person's User.
const USER_MODEL_REFUSAL: string =
  "You do not have permission to access another user's User.";

// What a read through a relation may read of a person (User's canReadOnRelationQuery columns).
const READ_OF_A_PERSON: Record<string, unknown> = {
  _id: true,
  name: true,
  email: true,
  profilePictureId: true,
};

describePostgres(
  "the people a record names by id, read by a member who is not a master admin, through the real server (#13790)",
  () => {
    const harness: PostgresListRouteHarness = new PostgresListRouteHarness({
      schemaPrefix: "people_by_id",
      tables: [],
    });

    // The list routes, as the app registers them.
    new UserAPI();
    new TeamMemberAPI();

    const projectId: ObjectID = ObjectID.generate();
    const otherProjectId: ObjectID = ObjectID.generate();

    // An owner of the project - in its Owners team - and no master admin: the issue's reader.
    const olgaId: ObjectID = ObjectID.generate();
    // A member, in two of the project's teams.
    const benId: ObjectID = ObjectID.generate();
    // A member whose one team may only look at monitors.
    const vicId: ObjectID = ObjectID.generate();
    // A member of another project only.
    const carolId: ObjectID = ObjectID.generate();
    // Invited to the project, not joined: their account has a name of its own.
    const paulaId: ObjectID = ObjectID.generate();

    async function insertPerson(data: {
      id: ObjectID;
      name: string;
      email: string;
    }): Promise<void> {
      await harness.insert("User", {
        _id: data.id,
        name: data.name,
        email: data.email,
        slug: data.id.toString(),
        version: 1,
      });
    }

    beforeAll(async () => {
      await harness.setUp();

      await harness.insertProject(projectId, "Payments");
      await harness.insertProject(otherProjectId, "Elsewhere");

      await insertPerson({
        id: olgaId,
        name: "Olga Owner",
        email: "olga@example.com",
      });
      await insertPerson({
        id: benId,
        name: "Ben Builder",
        email: "ben@example.com",
      });
      await insertPerson({
        id: vicId,
        name: "Vic Viewer",
        email: "vic@example.com",
      });
      await insertPerson({
        id: carolId,
        name: "Carol Elsewhere",
        email: "carol@example.com",
      });
      await insertPerson({
        id: paulaId,
        name: "Paula Private",
        email: "paula.private@example.com",
      });

      await harness.insertTeamPermission({
        userId: olgaId,
        projectId: projectId,
        teamId: ObjectID.generate(),
        permission: Permission.ProjectOwner,
      });

      for (const permission of [
        Permission.ProjectMember,
        Permission.ProjectMember,
      ]) {
        await harness.insertTeamPermission({
          userId: benId,
          projectId: projectId,
          teamId: ObjectID.generate(),
          permission: permission,
        });
      }

      await harness.insertTeamPermission({
        userId: vicId,
        projectId: projectId,
        teamId: ObjectID.generate(),
        permission: Permission.MonitorViewer,
      });

      await harness.insertTeamPermission({
        userId: carolId,
        projectId: otherProjectId,
        teamId: ObjectID.generate(),
        permission: Permission.ProjectOwner,
      });

      // Paula: invited to one of the project's teams under the name the inviter typed.
      const invitingTeamId: ObjectID = ObjectID.generate();

      await harness.insert("Team", {
        _id: invitingTeamId,
        projectId: projectId,
        name: "On-call",
        slug: invitingTeamId.toString(),
        version: 1,
      });
      await harness.insert("TeamMember", {
        _id: ObjectID.generate(),
        projectId: projectId,
        teamId: invitingTeamId,
        userId: paulaId,
        hasAcceptedInvitation: false,
        inviteeName: "Paula from Payments",
        inviteeEmail: "paula@payments.example.com",
        version: 1,
      });
    }, 600000);

    afterAll(async () => {
      await harness.tearDown();
    });

    function namesOf(users: Array<User>): Array<string> {
      return users
        .map((user: User): string => {
          return user.name?.toString() || "";
        })
        .sort();
    }

    // The people `readerId` is told of, by the Criteria card's own read.
    async function readPeopleAs(data: {
      readerId: ObjectID;
      userIds: Array<ObjectID>;
    }): Promise<{ users: Array<User>; reads: Array<ListRequest> }> {
      const reads: Array<ListRequest> = harness.routeModelAPIReads({
        userId: data.readerId,
        projectId: projectId,
      });

      const users: Array<User> = await ProjectUser.readProjectUsersByIds({
        projectId: projectId,
        userIds: data.userIds,
      });

      return { users: users, reads: reads };
    }

    test("REGRESSION: the User route still refuses an owner of the project, no master admin, a list of their colleagues by id - the read the Criteria card made", async () => {
      await expect(
        harness.list<User>({
          path: "/user",
          query: { _id: new Includes([benId, olgaId]) },
          select: { name: true, email: true },
          limit: 2,
          skip: 0,
          userId: olgaId,
          projectId: projectId,
        }),
      ).rejects.toThrow(USER_MODEL_REFUSAL);
    });

    test("the User route reads a member their own account, and only theirs", async () => {
      const page: ListedPage<User> = await harness.list<User>({
        path: "/user",
        query: {},
        select: { name: true },
        limit: 10,
        skip: 0,
        userId: olgaId,
        projectId: projectId,
      });

      expect(
        page.rows.map((user: User): string => {
          return String(user._id);
        }),
      ).toEqual([olgaId.toString()]);
    });

    test("the Criteria card's read names the project's people for its owner - each once, through the memberships, never the User route", async () => {
      const { users, reads } = await readPeopleAs({
        readerId: olgaId,
        userIds: [benId, olgaId, vicId],
      });

      expect(namesOf(users)).toEqual([
        "Ben Builder",
        "Olga Owner",
        "Vic Viewer",
      ]);
      expect(
        reads.map((read: ListRequest): string => {
          return read.path;
        }),
      ).toEqual(["/team-member"]);
    });

    test("and for a member who may only look at monitors", async () => {
      const { users } = await readPeopleAs({
        readerId: vicId,
        userIds: [benId, olgaId],
      });

      expect(namesOf(users)).toEqual(["Ben Builder", "Olga Owner"]);
    });

    test("names nobody of another project", async () => {
      const { users } = await readPeopleAs({
        readerId: olgaId,
        userIds: [carolId, benId],
      });

      expect(namesOf(users)).toEqual(["Ben Builder"]);
    });

    test("the project the request is in is the project read, whatever the query names", async () => {
      const page: ListedPage<TeamMember> = await harness.list<TeamMember>({
        path: "/team-member",
        query: {
          projectId: otherProjectId,
          userId: new Includes([carolId]),
        },
        select: { user: READ_OF_A_PERSON },
        limit: 10,
        skip: 0,
        userId: olgaId,
        projectId: projectId,
      });

      expect(page.rows).toHaveLength(0);
    });

    test("someone outside the project reads none of its people", async () => {
      await expect(
        harness.list<TeamMember>({
          path: "/team-member",
          query: { userId: new Includes([benId, olgaId]) },
          select: { user: READ_OF_A_PERSON },
          limit: 10,
          skip: 0,
          userId: carolId,
          projectId: projectId,
        }),
      ).rejects.toThrow(/permission/i);
    });

    test("someone invited who has not joined is named as the project invited them - never by their account's own name or address", async () => {
      const { users } = await readPeopleAs({
        readerId: olgaId,
        userIds: [paulaId],
      });

      expect(users).toHaveLength(1);
      expect(users[0]!.name?.toString()).toBe("Paula from Payments");
      expect(users[0]!.email?.toString()).toBe("paula@payments.example.com");

      const shown: string = JSON.stringify(
        users.map((user: User): Record<string, unknown> => {
          return User.toJSON(user, User);
        }),
      );

      expect(shown).not.toContain("Paula Private");
      expect(shown).not.toContain("paula.private@example.com");
    });

    test("of each person, only their id, name, address and picture", async () => {
      const { users } = await readPeopleAs({
        readerId: olgaId,
        userIds: [benId],
      });

      expect(users).toHaveLength(1);

      const read: Record<string, unknown> = User.toJSON(users[0]!, User);
      const columns: Array<string> = Object.keys(read).filter(
        (key: string): boolean => {
          return read[key] !== undefined && read[key] !== null;
        },
      );

      for (const column of columns) {
        expect(["_id", "name", "email", "profilePictureId"]).toContain(column);
      }

      expect(users[0]!.name?.toString()).toBe("Ben Builder");
      expect(users[0]!.email?.toString()).toBe("ben@example.com");
    });
  },
);
