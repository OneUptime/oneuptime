import OnCallDutyPolicySchedule from "../../../../../Models/DatabaseModels/OnCallDutyPolicySchedule";
import BaseModel from "../../../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import OwnedByFilter from "../../../../../Server/Types/Database/OwnedByFilter";
import ModelPermission from "../../../../../Server/Types/Database/Permissions/Index";
import { CheckReadPermissionType } from "../../../../../Server/Types/Database/Permissions/ReadPermission";
import Query from "../../../../../Server/Types/Database/Query";
import QueryUtil from "../../../../../Server/Types/Database/QueryUtil";
import DatabaseCommonInteractionProps from "../../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import OwnedBy, {
  OwnedByMatch,
} from "../../../../../Types/BaseDatabase/OwnedBy";
import BadDataException from "../../../../../Types/Exception/BadDataException";
import NotAuthorizedException from "../../../../../Types/Exception/NotAuthorizedException";
import { JSONObject } from "../../../../../Types/JSON";
import JSONFunctions from "../../../../../Types/JSONFunctions";
import ObjectID from "../../../../../Types/ObjectID";
import Permission from "../../../../../Types/Permission";
import { customDomainCaller } from "../../../API/CustomDomainCallers";
import { ON_HIGHEST_PLAN } from "../../../TestingUtils/RequestPlan";
import { describe, expect, test } from "@jest/globals";
import { FindOperator } from "typeorm";

/*
 * "OWNER IS ME" AND "OWNER IS MY TEAMS", READ FOR WHOEVER ASKS (#12702).
 *
 * The Owner chip of every list offers Me and My teams beside the project's
 * people and teams. They reach the server as words - { me: true },
 * { myTeams: true } - however they were kept: a saved view shared with the
 * project, a link sent to a teammate. The server reads them for each request
 * from what it knows of the caller - the person signed in, and the teams
 * they are an accepted member of in the project - before anything else reads
 * the query (OwnedByFilter.readForCaller). So:
 *
 *   - one view, opened by two people, lists each one's own records;
 *   - nobody names someone else's teams this way: the ids come from the
 *     server, never from the request;
 *   - it narrows the list as any owner named by id does, under every
 *     permission that holds for that: reading the owner tables included;
 *   - a request no person makes (an API key), or one with no project's
 *     teams, is told so, never answered as though it named nobody.
 *
 * Every case goes through ModelPermission, the entry point every read,
 * update and delete takes before anything reaches the database.
 */

const PROJECT_ID: ObjectID = ObjectID.generate();
const ADA: string = "0d4c9b2e-6a3f-4e1d-9b7a-2c5e8f1a3b60";
const SRE_TEAM: string = "2f6ebd40-8c51-4a3f-9d9c-4e7a0b3c5d82";
const PAYMENTS_TEAM: string = "3a7fce51-9d62-4b40-8eaa-5f8b1c4d6e93";

const ALIAS: string = "OnCallDutyPolicySchedule._id";

// A member of the project, holding `permissions`, in `teamIds`.
function member(data: {
  permissions?: Array<Permission> | undefined;
  teamIds?: Array<string> | undefined;
}): DatabaseCommonInteractionProps {
  const props: DatabaseCommonInteractionProps = {
    ...customDomainCaller({
      permissions: data.permissions || [Permission.ProjectMember],
      projectId: PROJECT_ID,
    }),
    ...ON_HIGHEST_PLAN,
  };

  props.userTeamIds = (data.teamIds || []).map((id: string): ObjectID => {
    return new ObjectID(id);
  });

  return props;
}

// The filter as a saved view or a link keeps it, and a request carries it.
function asSent(data: {
  match?: OwnedByMatch;
  me?: boolean;
  myTeams?: boolean;
  userIds?: Array<string>;
}): OwnedBy {
  const sent: JSONObject = JSON.parse(
    JSON.stringify(JSONFunctions.serialize({ owners: new OwnedBy(data) })),
  ) as JSONObject;

  return (JSONFunctions.deserialize(sent) as JSONObject)["owners"] as OwnedBy;
}

async function checkRead(
  query: Record<string, unknown>,
  props: DatabaseCommonInteractionProps,
): Promise<CheckReadPermissionType<BaseModel>> {
  return await ModelPermission.checkReadQueryPermission<BaseModel>(
    OnCallDutyPolicySchedule,
    query as Query<BaseModel>,
    { _id: true },
    props,
  );
}

async function refusalOf(
  query: Record<string, unknown>,
  props: DatabaseCommonInteractionProps,
): Promise<Error | null> {
  try {
    await checkRead(query, props);
    return null;
  } catch (err) {
    return err as Error;
  }
}

interface IdCondition {
  // As a SELECT runs it.
  sql: string;
  // Every id it binds.
  boundIds: Array<string>;
}

// The conditions the checked query holds on the schedules' ids.
function idConditionOf(condition: unknown): IdCondition {
  const conditions: Array<FindOperator<any>> = [];

  const flatten: (each: FindOperator<any>) => void = (
    each: FindOperator<any>,
  ): void => {
    if (each.type === "and") {
      for (const child of each.value as unknown as Array<FindOperator<any>>) {
        flatten(child);
      }
      return;
    }

    conditions.push(each);
  };

  flatten(condition as FindOperator<any>);

  return {
    sql: conditions
      .map((each: FindOperator<any>): string => {
        return each.getSql ? each.getSql(ALIAS) : "";
      })
      .join(" AND "),
    boundIds: conditions.flatMap((each: FindOperator<any>): Array<string> => {
      return Object.values(
        (each.objectLiteralParameters || {}) as Record<string, unknown>,
      ).flatMap((value: unknown): Array<string> => {
        return Array.isArray(value)
          ? value.map((item: unknown): string => {
              return String(item);
            })
          : [String(value)];
      });
    }),
  };
}

function readCondition(
  result: CheckReadPermissionType<BaseModel>,
): IdCondition {
  return idConditionOf((result.query as Record<string, unknown>)["_id"]);
}

const PEOPLE_TABLE: string =
  '"OnCallDutyPolicyScheduleOwnerUser"."userId" IN (';
const TEAMS_TABLE: string = '"OnCallDutyPolicyScheduleOwnerTeam"."teamId" IN (';

describe("Owner is Me, and Owner is My teams, on the server", () => {
  test("Me is the person asking: the people's table, by their id", async () => {
    const props: DatabaseCommonInteractionProps = member({
      teamIds: [SRE_TEAM],
    });

    const condition: IdCondition = readCondition(
      await checkRead({ owners: asSent({ me: true }) }, props),
    );

    expect(condition.sql).toContain(PEOPLE_TABLE);
    // Their own records, not their teams'.
    expect(condition.sql).not.toContain("OnCallDutyPolicyScheduleOwnerTeam");
    expect(condition.boundIds).toContain(props.userId!.toString());
    expect(condition.boundIds).not.toContain(SRE_TEAM);
  });

  test("My teams are the teams the person asking is a member of: the teams' table, by those teams", async () => {
    const props: DatabaseCommonInteractionProps = member({
      teamIds: [SRE_TEAM, PAYMENTS_TEAM],
    });

    const condition: IdCondition = readCondition(
      await checkRead({ owners: asSent({ myTeams: true }) }, props),
    );

    expect(condition.sql).toContain(TEAMS_TABLE);
    expect(condition.sql).not.toContain("OnCallDutyPolicyScheduleOwnerUser");
    expect(condition.boundIds).toEqual(
      expect.arrayContaining([SRE_TEAM, PAYMENTS_TEAM]),
    );
    expect(condition.boundIds).not.toContain(props.userId!.toString());
  });

  test("Me, My teams and a person picked by name: one filter, any of them", async () => {
    const props: DatabaseCommonInteractionProps = member({
      teamIds: [SRE_TEAM],
    });

    const condition: IdCondition = readCondition(
      await checkRead(
        { owners: asSent({ me: true, myTeams: true, userIds: [ADA] }) },
        props,
      ),
    );

    expect(condition.sql).toContain(PEOPLE_TABLE);
    expect(condition.sql).toContain(TEAMS_TABLE);
    expect(condition.sql).toContain(" UNION ALL ");
    expect(condition.boundIds).toEqual(
      expect.arrayContaining([ADA, props.userId!.toString(), SRE_TEAM]),
    );
  });

  test("one view, kept once, lists each reader's own: two members, two answers", async () => {
    const kept: () => OwnedBy = (): OwnedBy => {
      return asSent({ me: true, myTeams: true });
    };

    const ada: DatabaseCommonInteractionProps = member({
      teamIds: [SRE_TEAM],
    });
    const grace: DatabaseCommonInteractionProps = member({
      teamIds: [PAYMENTS_TEAM],
    });

    const forAda: IdCondition = readCondition(
      await checkRead({ owners: kept() }, ada),
    );
    const forGrace: IdCondition = readCondition(
      await checkRead({ owners: kept() }, grace),
    );

    expect(forAda.boundIds).toEqual(
      expect.arrayContaining([ada.userId!.toString(), SRE_TEAM]),
    );
    expect(forAda.boundIds).not.toContain(grace.userId!.toString());
    expect(forAda.boundIds).not.toContain(PAYMENTS_TEAM);

    expect(forGrace.boundIds).toEqual(
      expect.arrayContaining([grace.userId!.toString(), PAYMENTS_TEAM]),
    );
    expect(forGrace.boundIds).not.toContain(ada.userId!.toString());
    expect(forGrace.boundIds).not.toContain(SRE_TEAM);
  });

  test("a member who joins a team has its records in My teams from their next read", async () => {
    const userId: ObjectID = ObjectID.generate();
    const before: DatabaseCommonInteractionProps = {
      ...member({ teamIds: [SRE_TEAM] }),
      userId: userId,
    };
    const after: DatabaseCommonInteractionProps = {
      ...member({ teamIds: [SRE_TEAM, PAYMENTS_TEAM] }),
      userId: userId,
    };

    expect(
      readCondition(
        await checkRead({ owners: asSent({ myTeams: true }) }, before),
      ).boundIds,
    ).not.toContain(PAYMENTS_TEAM);
    expect(
      readCondition(
        await checkRead({ owners: asSent({ myTeams: true }) }, after),
      ).boundIds,
    ).toContain(PAYMENTS_TEAM);
  });

  test("a member in no team: My teams lists nothing, and not My teams everything", async () => {
    const props: () => DatabaseCommonInteractionProps =
      (): DatabaseCommonInteractionProps => {
        return member({ teamIds: [] });
      };

    expect(
      readCondition(
        await checkRead({ owners: asSent({ myTeams: true }) }, props()),
      ).sql,
    ).toBe("(FALSE)");

    expect(
      readCondition(
        await checkRead(
          {
            owners: asSent({ match: OwnedByMatch.NoneOf, myTeams: true }),
          },
          props(),
        ),
      ).sql,
    ).toBe("(TRUE)");

    // Their own records still count beside their teams'.
    const both: IdCondition = readCondition(
      await checkRead({ owners: asSent({ me: true, myTeams: true }) }, props()),
    );

    expect(both.sql).toContain(PEOPLE_TABLE);
    expect(both.sql).not.toContain(TEAMS_TABLE);
  });

  test("not Me, and not My teams: the records none of them own, unowned ones too", async () => {
    const props: DatabaseCommonInteractionProps = member({
      teamIds: [SRE_TEAM],
    });

    const condition: IdCondition = readCondition(
      await checkRead(
        {
          owners: asSent({
            match: OwnedByMatch.NoneOf,
            me: true,
            myTeams: true,
          }),
        },
        props,
      ),
    );

    expect(condition.sql).toContain(
      'NOT EXISTS (SELECT 1 FROM "OnCallDutyPolicyScheduleOwnerUser"',
    );
    expect(condition.sql).toContain(
      'NOT EXISTS (SELECT 1 FROM "OnCallDutyPolicyScheduleOwnerTeam"',
    );
    expect(condition.boundIds).toEqual(
      expect.arrayContaining([props.userId!.toString(), SRE_TEAM]),
    );
  });

  test("the query it was handed is not changed: the list and its count each read it for the caller", async () => {
    const owners: OwnedBy = asSent({ me: true });
    const query: Record<string, unknown> = { owners: owners };

    await checkRead(query, member({ teamIds: [] }));

    expect(query["owners"]).toBe(owners);
    expect(() => {
      return owners.getOwnerUserIds();
    }).toThrow(BadDataException);
  });

  describe("refused, never answered as though it named nobody", () => {
    test("Me, from an API key: no person asks", async () => {
      const apiKey: DatabaseCommonInteractionProps = {
        ...customDomainCaller({
          permissions: [Permission.ProjectOwner],
          projectId: PROJECT_ID,
          isApiKey: true,
        }),
        ...ON_HIGHEST_PLAN,
      };

      for (const owners of [
        asSent({ me: true }),
        asSent({ match: OwnedByMatch.NoneOf, me: true }),
      ]) {
        const error: Error | null = await refusalOf({ owners }, apiKey);

        expect(error).toBeInstanceOf(BadDataException);
        expect(error?.message).toContain(
          '"owners" with me names the person asking',
        );
      }

      // The same key names people by their ids, as it always could.
      expect(
        await refusalOf({ owners: asSent({ userIds: [ADA] }) }, apiKey),
      ).toBeNull();
    });

    test("My teams, from an API key or a request with no project's teams", async () => {
      const apiKey: DatabaseCommonInteractionProps = {
        ...customDomainCaller({
          permissions: [Permission.ProjectOwner],
          projectId: PROJECT_ID,
          isApiKey: true,
        }),
        ...ON_HIGHEST_PLAN,
      };
      const noTeamsRead: DatabaseCommonInteractionProps = member({});
      delete noTeamsRead.userTeamIds;

      for (const props of [apiKey, noTeamsRead]) {
        const error: Error | null = await refusalOf(
          { owners: asSent({ match: OwnedByMatch.NoneOf, myTeams: true }) },
          props,
        );

        expect(error).toBeInstanceOf(BadDataException);
        expect(error?.message).toContain(
          '"owners" with myTeams names the teams the person asking is a member of',
        );
      }

      // Me needs no teams.
      expect(
        await refusalOf({ owners: asSent({ me: true }) }, noTeamsRead),
      ).toBeNull();
    });

    test("Me, in a read of the server's own: it is nobody", async () => {
      const error: Error | null = await refusalOf(
        { owners: asSent({ me: true }), projectId: PROJECT_ID },
        { isRoot: true },
      );

      expect(error).toBeInstanceOf(BadDataException);
    });

    test("a filter that says Me and never went through the permission checks is never answered", () => {
      expect(() => {
        return QueryUtil.serializeQuery(OnCallDutyPolicySchedule, {
          owners: asSent({ me: true }),
        } as Query<OnCallDutyPolicySchedule>);
      }).toThrow(
        '"owners" with me is read for the person asking, and this one was read for nobody.',
      );
    });
  });

  describe("held to the owner tables' read, as any owner named by id", () => {
    test("a reader of schedules who may not read their owners has neither", async () => {
      const props: DatabaseCommonInteractionProps = member({
        permissions: [Permission.ReadProjectOnCallDutyPolicySchedule],
        teamIds: [SRE_TEAM],
      });

      for (const owners of [
        asSent({ me: true }),
        asSent({ myTeams: true }),
        asSent({ match: OwnedByMatch.NoneOf, me: true }),
      ]) {
        expect(await refusalOf({ owners }, props)).toBeInstanceOf(
          NotAuthorizedException,
        );
      }
    });

    test("a reader of the people's table has Me, not My teams - even in no team", async () => {
      for (const teamIds of [[SRE_TEAM], []]) {
        const props: () => DatabaseCommonInteractionProps =
          (): DatabaseCommonInteractionProps => {
            return member({
              permissions: [
                Permission.ReadProjectOnCallDutyPolicySchedule,
                Permission.ReadOnCallDutyPolicyScheduleOwnerUser,
              ],
              teamIds: teamIds,
            });
          };

        expect(
          await refusalOf({ owners: asSent({ me: true }) }, props()),
        ).toBeNull();

        const error: Error | null = await refusalOf(
          { owners: asSent({ myTeams: true }) },
          props(),
        );

        expect(error).toBeInstanceOf(NotAuthorizedException);
        expect(error?.message).toContain("On-Call Schedule Team Owner");
      }
    });

    test("a reader of the teams' table has My teams, not Me", async () => {
      const props: () => DatabaseCommonInteractionProps =
        (): DatabaseCommonInteractionProps => {
          return member({
            permissions: [
              Permission.ReadProjectOnCallDutyPolicySchedule,
              Permission.ReadOnCallDutyPolicyScheduleOwnerTeam,
            ],
            teamIds: [SRE_TEAM],
          });
        };

      expect(
        await refusalOf({ owners: asSent({ myTeams: true }) }, props()),
      ).toBeNull();

      const error: Error | null = await refusalOf(
        { owners: asSent({ me: true }) },
        props(),
      );

      expect(error).toBeInstanceOf(NotAuthorizedException);
      expect(error?.message).toContain("On-Call Schedule User Owner");
    });
  });

  describe("an update and a delete read it for the caller too", () => {
    test("a delete by query: its filter names the person asking", async () => {
      const props: DatabaseCommonInteractionProps = member({
        permissions: [Permission.ProjectOwner],
        teamIds: [SRE_TEAM],
      });

      const checked: Record<string, unknown> =
        (await ModelPermission.checkDeleteQueryPermission(
          OnCallDutyPolicySchedule,
          {
            owners: asSent({ me: true, myTeams: true }),
          } as Query<OnCallDutyPolicySchedule>,
          props,
        )) as Record<string, unknown>;

      const owners: OwnedBy = checked["owners"] as OwnedBy;

      expect(owners.getOwnerUserIds()).toEqual([props.userId!.toString()]);
      expect(owners.getOwnerTeamIds()).toEqual([SRE_TEAM]);
    });

    test("an update by query: its records are the caller's", async () => {
      const props: DatabaseCommonInteractionProps = member({
        permissions: [Permission.ProjectOwner],
        teamIds: [SRE_TEAM],
      });

      const checked: Query<OnCallDutyPolicySchedule> =
        await ModelPermission.checkUpdateQueryPermissions(
          OnCallDutyPolicySchedule,
          {
            owners: asSent({ me: true }),
          } as Query<OnCallDutyPolicySchedule>,
          { description: "Reviewed" },
          props,
        );

      const condition: IdCondition = idConditionOf(
        (checked as Record<string, unknown>)["_id"],
      );

      expect(condition.sql).toContain(PEOPLE_TABLE);
      expect(condition.boundIds).toContain(props.userId!.toString());
    });
  });

  describe("OwnedByFilter.readForCaller", () => {
    test("leaves a query without me or myTeams as it was - the same object", () => {
      const query: Record<string, unknown> = {
        owners: new OwnedBy({ teamIds: [SRE_TEAM] }),
        name: "Payments",
      };

      expect(OwnedByFilter.readForCaller(query, member({ teamIds: [] }))).toBe(
        query,
      );
    });

    test("reads the filter into a new query, keeping every other key", () => {
      const props: DatabaseCommonInteractionProps = member({
        teamIds: [PAYMENTS_TEAM],
      });
      const query: Record<string, unknown> = {
        owners: asSent({ myTeams: true }),
        name: "Payments",
      };

      const read: Record<string, unknown> = OwnedByFilter.readForCaller(
        query,
        props,
      );

      expect(read).not.toBe(query);
      expect(read["name"]).toBe("Payments");
      expect((read["owners"] as OwnedBy).getOwnerTeamIds()).toEqual([
        PAYMENTS_TEAM,
      ]);
    });
  });
});
