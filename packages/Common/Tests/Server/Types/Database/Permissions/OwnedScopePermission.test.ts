import DatabaseRequestType from "../../../../../Server/Types/BaseDatabase/DatabaseRequestType";
import OwnedScopePermission from "../../../../../Server/Types/Database/Permissions/OwnedScopePermission";
import OwnerTableRegistry, {
  OwnerTablePair,
} from "../../../../../Server/Types/Database/Permissions/OwnerTableRegistry";
import QueryUtil from "../../../../../Server/Types/Database/QueryUtil";
import AIInsight from "../../../../../Models/DatabaseModels/AIInsight";
import BaseModel from "../../../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Incident from "../../../../../Models/DatabaseModels/Incident";
import IncidentInternalNote from "../../../../../Models/DatabaseModels/IncidentInternalNote";
import Monitor from "../../../../../Models/DatabaseModels/Monitor";
import StatusPage from "../../../../../Models/DatabaseModels/StatusPage";
import StatusPageAnnouncement from "../../../../../Models/DatabaseModels/StatusPageAnnouncement";
import TelemetryException from "../../../../../Models/DatabaseModels/TelemetryException";
import DatabaseCommonInteractionProps from "../../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import { FindWhereProperty } from "../../../../../Types/BaseDatabase/Query";
import PermissionScope from "../../../../../Types/Database/AccessControl/PermissionScope";
import ObjectID from "../../../../../Types/ObjectID";
import Permission, {
  UserTenantAccessPermission,
} from "../../../../../Types/Permission";
import UserType from "../../../../../Types/UserType";
import { FindOperator } from "typeorm";

/*
 * THE OWNED SCOPE NARROWS A QUERY IN ITS OWN STATEMENT (#12191). A caller
 * whose grants reach only the records they or their teams own gets a
 * condition that reads the owner tables inside the query - the record's
 * id, or the key naming its parent, among the ids a subquery over the owner
 * tables selects - and no owner row is read to build it. Here, the SQL each
 * kind of model is narrowed by; OwnedRecordsInOneStatementPostgres runs it,
 * beside the lists of ids it replaced.
 */
describe("OwnedScopePermission.addOwnedScopeToQuery", () => {
  const projectId: ObjectID = ObjectID.generate();
  const userId: ObjectID = ObjectID.generate();
  const teamId: ObjectID = ObjectID.generate();

  function makeOwnedScopedMemberProps(data?: {
    teamIds?: Array<ObjectID>;
    isApiKey?: boolean;
  }): DatabaseCommonInteractionProps {
    const tenantPermission: UserTenantAccessPermission = {
      projectId,
      _type: "UserTenantAccessPermission",
      permissions: (data?.teamIds && data.teamIds.length > 0
        ? data.teamIds
        : [null]
      ).map((grantingTeamId: ObjectID | null) => {
        return {
          _type: "UserPermission",
          permission: Permission.ProjectMember,
          labelIds: [],
          isBlockPermission: false,
          scope: PermissionScope.Owned,
          ...(grantingTeamId ? { teamId: grantingTeamId } : {}),
        };
      }),
    };

    return {
      ...(data?.isApiKey ? { userType: UserType.API } : { userId }),
      tenantId: projectId,
      userTenantAccessPermission: {
        [projectId.toString()]: tenantPermission,
      },
    };
  }

  // The SQL of a condition, its parameters named P1, P2, ... as they first appear.
  function sqlOf(
    condition: unknown,
    alias: string,
  ): { sql: string; values: Array<unknown> } {
    const operator: FindOperator<unknown> = condition as FindOperator<unknown>;

    expect(operator).toBeInstanceOf(FindOperator);
    expect(operator.type).toBe("raw");

    const parameters: Record<string, unknown> =
      (operator.objectLiteralParameters || {}) as Record<string, unknown>;
    const names: Array<string> = [];

    const sql: string = String(operator.getSql!(alias)).replace(
      /:(\.\.\.)?(\w+)/g,
      (_match: string, spread: string | undefined, name: string): string => {
        if (!names.includes(name)) {
          names.push(name);
        }

        return `:${spread ? "..." : ""}P${names.indexOf(name) + 1}`;
      },
    );

    return {
      sql: sql,
      values: names.map((name: string): unknown => {
        return parameters[name];
      }),
    };
  }

  // The records the caller owns of one owner table, as the subquery reads them.
  function ownedBy(data: {
    table: string;
    key: string;
    owner: "userId" | "teamId";
    ownerParameter: string;
    projectParameter: string;
  }): string {
    const ownerMatch: string =
      data.owner === "userId"
        ? `= :${data.ownerParameter}`
        : `IN (:...${data.ownerParameter})`;

    return `SELECT "${data.table}"."${data.key}" FROM "${data.table}" WHERE "${data.table}"."${data.owner}" ${ownerMatch} AND "${data.table}"."projectId" = :${data.projectParameter} AND "${data.table}"."deletedAt" IS NULL AND "${data.table}"."${data.key}" IS NOT NULL`;
  }

  const OWNED_INCIDENTS: string = ownedBy({
    table: "IncidentOwnerUser",
    key: "incidentId",
    owner: "userId",
    ownerParameter: "P1",
    projectParameter: "P2",
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  it("preserves a caller-supplied FK filter on @OwnedThrough models", async () => {
    const incidentId: ObjectID = ObjectID.generate();
    const query: any = { incidentId, projectId };

    const result: any = await OwnedScopePermission.addOwnedScopeToQuery(
      IncidentInternalNote,
      query,
      makeOwnedScopedMemberProps(),
      DatabaseRequestType.Read,
    );

    /*
     * Regression: the Owned scope used to overwrite incidentId with
     * IN(<all owned incidents>), widening per-incident child queries
     * (notes/feed/owners) to every owned incident.
     */
    expect(result.incidentId).toBeInstanceOf(FindOperator);
    expect(result.incidentId.type).toBe("and");
    expect(result.incidentId.value[0].type).toBe("equal");
    expect(result.incidentId.value[0].value).toBe(incidentId.toString());
    expect(sqlOf(result.incidentId.value[1], "note.incidentId")).toEqual({
      sql: `(note.incidentId IN (${OWNED_INCIDENTS}))`,
      values: [userId.toString(), projectId.toString()],
    });
  });

  it("applies only the owned records' condition when the caller has no FK filter", async () => {
    const result: any = await OwnedScopePermission.addOwnedScopeToQuery(
      IncidentInternalNote,
      { projectId } as any,
      makeOwnedScopedMemberProps(),
      DatabaseRequestType.Read,
    );

    expect(sqlOf(result.incidentId, "note.incidentId").sql).toBe(
      `(note.incidentId IN (${OWNED_INCIDENTS}))`,
    );
    expect(result._id).toBeUndefined();
  });

  it("preserves a caller-supplied _id on top-level operational resources", async () => {
    const incidentId: ObjectID = ObjectID.generate();
    const query: any = { _id: incidentId.toString(), projectId };

    const result: any = await OwnedScopePermission.addOwnedScopeToQuery(
      Incident,
      query,
      makeOwnedScopedMemberProps(),
      DatabaseRequestType.Update,
    );

    /*
     * Regression: the Owned scope used to overwrite _id with
     * IN(<all owned ids>), so "get/update record X" could resolve
     * against a different owned record.
     */
    expect(result._id).toBeInstanceOf(FindOperator);
    expect(result._id.type).toBe("and");
    expect(result._id.value[0].type).toBe("equal");
    expect(result._id.value[0].value).toBe(incidentId.toString());
    expect(sqlOf(result._id.value[1], "_id")).toEqual({
      sql: `(_id IN (${OWNED_INCIDENTS}))`,
      values: [userId.toString(), projectId.toString()],
    });
  });

  it("reads the teams' owner table for the teams of the Owned grants, beside the member's own", async () => {
    const otherTeamId: ObjectID = ObjectID.generate();

    const result: any = await OwnedScopePermission.addOwnedScopeToQuery(
      Monitor,
      { projectId } as any,
      makeOwnedScopedMemberProps({ teamIds: [teamId, otherTeamId] }),
      DatabaseRequestType.Read,
    );

    expect(sqlOf(result._id, "Monitor._id")).toEqual({
      sql: `(Monitor._id IN (${ownedBy({
        table: "MonitorOwnerUser",
        key: "monitorId",
        owner: "userId",
        ownerParameter: "P1",
        projectParameter: "P2",
      })} UNION ALL ${ownedBy({
        table: "MonitorOwnerTeam",
        key: "monitorId",
        owner: "teamId",
        ownerParameter: "P3",
        projectParameter: "P2",
      })}))`,
      values: [
        userId.toString(),
        projectId.toString(),
        [teamId.toString(), otherTeamId.toString()],
      ],
    });
  });

  it("an API key of a team reads the teams' owner table alone", async () => {
    const result: any = await OwnedScopePermission.addOwnedScopeToQuery(
      Monitor,
      { projectId } as any,
      makeOwnedScopedMemberProps({ teamIds: [teamId], isApiKey: true }),
      DatabaseRequestType.Read,
    );

    expect(sqlOf(result._id, "Monitor._id")).toEqual({
      sql: `(Monitor._id IN (${ownedBy({
        table: "MonitorOwnerTeam",
        key: "monitorId",
        owner: "teamId",
        ownerParameter: "P1",
        projectParameter: "P2",
      })}))`,
      values: [[teamId.toString()], projectId.toString()],
    });
  });

  it("still matches nothing when no one could own a record for the caller", async () => {
    // An API key whose grant is no team's: no person, no team, no owner row.
    const result: any = await OwnedScopePermission.addOwnedScopeToQuery(
      Incident,
      { _id: ObjectID.generate().toString() } as any,
      makeOwnedScopedMemberProps({ isApiKey: true }),
      DatabaseRequestType.Read,
    );

    expect(result._id).toBeInstanceOf(FindOperator);
    expect(result._id.type).toBe("and");
    expect(sqlOf(result._id.value[1], "_id")).toEqual({
      sql: "TRUE = FALSE",
      values: [],
    });
  });

  it("does not restrict users that also hold a non-Owned grant", async () => {
    const incidentId: ObjectID = ObjectID.generate();
    const tenantPermission: UserTenantAccessPermission = {
      projectId,
      _type: "UserTenantAccessPermission",
      permissions: [
        {
          _type: "UserPermission",
          permission: Permission.ProjectMember,
          labelIds: [],
          isBlockPermission: false,
          scope: PermissionScope.All,
        },
      ],
    };

    const result: any = await OwnedScopePermission.addOwnedScopeToQuery(
      IncidentInternalNote,
      { incidentId } as any,
      {
        userId,
        tenantId: projectId,
        userTenantAccessPermission: {
          [projectId.toString()]: tenantPermission,
        },
      },
      DatabaseRequestType.Read,
    );

    expect(result.incidentId).toBe(incidentId);
  });

  /*
   * An AI insight is about the service it names, or about no service - the
   * project's own. Under Owned-only grants it reads the insights about the
   * services the user owns, and the project's own; never one about a
   * service the user does not own.
   */
  it("keeps the insights about owned services and about no service", async () => {
    const result: any = await OwnedScopePermission.addOwnedScopeToQuery(
      AIInsight,
      { projectId } as any,
      makeOwnedScopedMemberProps(),
      DatabaseRequestType.Read,
    );

    expect(sqlOf(result.telemetryServiceId, "insight.serviceId")).toEqual({
      sql: `(insight.serviceId IN (${ownedBy({
        table: "ServiceOwnerUser",
        key: "serviceId",
        owner: "userId",
        ownerParameter: "P1",
        projectParameter: "P2",
      })}) OR insight.serviceId IS NULL)`,
      values: [userId.toString(), projectId.toString()],
    });
    expect(result._id).toBeUndefined();
  });

  it("keeps only the insights about no service when no one could own one for the caller", async () => {
    const result: any = await OwnedScopePermission.addOwnedScopeToQuery(
      AIInsight,
      { projectId } as any,
      makeOwnedScopedMemberProps({ isApiKey: true }),
      DatabaseRequestType.Read,
    );

    expect(sqlOf(result.telemetryServiceId, "insight.serviceId").sql).toBe(
      "(insight.serviceId IS NULL)",
    );
  });

  it("keeps a caller-supplied service filter next to the owned services", async () => {
    const serviceId: ObjectID = ObjectID.generate();

    const result: any = await OwnedScopePermission.addOwnedScopeToQuery(
      AIInsight,
      { telemetryServiceId: serviceId.toString(), projectId } as any,
      makeOwnedScopedMemberProps(),
      DatabaseRequestType.Read,
    );

    expect(result.telemetryServiceId.type).toBe("and");
    expect(result.telemetryServiceId.value[0].value).toBe(serviceId.toString());
    expect(result.telemetryServiceId.value[1].type).toBe("raw");
  });

  it("leaves a note of no incident out: only models that keep unattributed rows keep one", async () => {
    const result: any = await OwnedScopePermission.addOwnedScopeToQuery(
      IncidentInternalNote,
      { projectId } as any,
      makeOwnedScopedMemberProps(),
      DatabaseRequestType.Read,
    );

    expect(sqlOf(result.incidentId, "note.incidentId").sql).not.toContain(
      "IS NULL)",
    );
    expect(result._id).toBeUndefined();
  });

  /*
   * An exception's key names a record of one of several kinds, or the
   * project itself: the records of every one of those kinds the caller
   * owns, read in one subquery, and the project's own id beside them.
   */
  it("reads the owner tables of every kind a polymorphic key may name, and keeps the project's own rows", async () => {
    const result: any = await OwnedScopePermission.addOwnedScopeToQuery(
      TelemetryException,
      { projectId } as any,
      makeOwnedScopedMemberProps({ teamIds: [teamId] }),
      DatabaseRequestType.Read,
    );

    const parentModels: Array<{ name: string }> =
      OwnedScopePermission.getOwnedThrough(TelemetryException)!
        .parentModels as unknown as Array<{ name: string }>;

    expect(parentModels.length).toBeGreaterThan(3);

    const { sql, values } = sqlOf(
      result.primaryEntityId,
      "exception.primaryEntityId",
    );

    const subquery: string = parentModels
      .map((kind: { name: string }): string => {
        const pair: OwnerTablePair = OwnerTableRegistry.get(kind.name)!;

        return `${ownedBy({
          table: new pair.ownerUserService.modelType().tableName,
          key: pair.fkColumn,
          owner: "userId",
          ownerParameter: "P1",
          projectParameter: "P2",
        })} UNION ALL ${ownedBy({
          table: new pair.ownerTeamService.modelType().tableName,
          key: pair.fkColumn,
          owner: "teamId",
          ownerParameter: "P3",
          projectParameter: "P2",
        })}`;
      })
      .join(" UNION ALL ");

    expect(sql).toBe(
      `(exception.primaryEntityId IN (${subquery}) OR exception.primaryEntityId IN (:...P4))`,
    );
    expect(values).toEqual([
      userId.toString(),
      projectId.toString(),
      [teamId.toString()],
      [projectId.toString()],
    ]);
  });

  it("reads no owner row of its own to narrow a query, of any kind", async () => {
    const findBys: Array<jest.SpyInstance> = [];

    for (const pair of OwnerTableRegistry.values()) {
      for (const service of [pair.ownerUserService, pair.ownerTeamService]) {
        findBys.push(jest.spyOn(service, "findBy"));
      }
    }

    for (const modelType of [
      Monitor,
      Incident,
      IncidentInternalNote,
      AIInsight,
      TelemetryException,
    ] as Array<{ new (): BaseModel }>) {
      for (const type of [
        DatabaseRequestType.Read,
        DatabaseRequestType.Update,
        DatabaseRequestType.Delete,
      ]) {
        await OwnedScopePermission.addOwnedScopeToQuery(
          modelType,
          { projectId } as any,
          makeOwnedScopedMemberProps({ teamIds: [teamId] }),
          type,
        );
      }
    }

    for (const findBy of findBys) {
      expect(findBy).not.toHaveBeenCalled();
    }
  });
});

describe("OwnedScopePermission's parents, read through a key or a join table", () => {
  const projectId: ObjectID = ObjectID.generate();
  const userId: ObjectID = ObjectID.generate();

  const props: DatabaseCommonInteractionProps = {
    userId,
    tenantId: projectId,
    userTenantAccessPermission: {},
  };

  // The announcements' join table, as a migrated database describes it.
  beforeEach(() => {
    jest.spyOn(QueryUtil, "getManyToManyRelationMetadata").mockImplementation(((
      modelType: unknown,
      propertyPath: string,
    ) => {
      return modelType === StatusPageAnnouncement &&
        propertyPath === "statusPages"
        ? {
            joinTableName: "AnnouncementStatusPage",
            ownerColumnName: "announcementId",
            relationColumnName: "statusPageId",
          }
        : null;
    }) as never);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  function sqlWithoutParameters(condition: unknown, alias: string): string {
    const operator: FindOperator<unknown> = condition as FindOperator<unknown>;

    expect(operator).toBeInstanceOf(FindOperator);

    return String(operator.getSql!(alias)).replace(/:(\.\.\.)?\w+/g, "?");
  }

  const OWNED_PAGES: string =
    'SELECT "StatusPageOwnerUser"."statusPageId" FROM "StatusPageOwnerUser" WHERE "StatusPageOwnerUser"."userId" = ? AND "StatusPageOwnerUser"."projectId" = ? AND "StatusPageOwnerUser"."deletedAt" IS NULL AND "StatusPageOwnerUser"."statusPageId" IS NOT NULL';

  it("keeps the records linked to an owned parent through the join table, in the same statement", async () => {
    const query: any = await OwnedScopePermission.addOwnedParentsToQuery({
      modelType: StatusPageAnnouncement,
      query: {} as any,
      props: props,
      parentModelType: StatusPage,
      relation: "statusPages",
      relationColumn: new StatusPageAnnouncement().getTableColumnMetadata(
        "statusPages",
      ),
      teamIds: [],
    });

    expect(sqlWithoutParameters(query._id, "announcement._id")).toBe(
      `(announcement._id IN (SELECT "AnnouncementStatusPage"."announcementId" FROM "AnnouncementStatusPage" WHERE "AnnouncementStatusPage"."statusPageId" IN (${OWNED_PAGES})))`,
    );
  });

  it("keeps the records whose key names an owned parent", async () => {
    const owned: {
      columnName: string | null;
      condition: FindWhereProperty<any>;
    } | null = await OwnedScopePermission.getOwnedParentsCondition({
      modelType: IncidentInternalNote,
      props: props,
      parentModelType: Incident,
      relation: "incident",
      relationColumn: new IncidentInternalNote().getTableColumnMetadata(
        "incident",
      ),
      teamIds: [],
    });

    expect(owned!.columnName).toBe("incidentId");
    expect(sqlWithoutParameters(owned!.condition, "note.incidentId")).toBe(
      '(note.incidentId IN (SELECT "IncidentOwnerUser"."incidentId" FROM "IncidentOwnerUser" WHERE "IncidentOwnerUser"."userId" = ? AND "IncidentOwnerUser"."projectId" = ? AND "IncidentOwnerUser"."deletedAt" IS NULL AND "IncidentOwnerUser"."incidentId" IS NOT NULL))',
    );
  });

  it("the condition on the records of owned parents through a join table, for a grant beside labels", async () => {
    const owned: {
      columnName: string | null;
      condition: FindWhereProperty<any>;
    } | null = await OwnedScopePermission.getOwnedParentsCondition({
      modelType: StatusPageAnnouncement,
      props: props,
      parentModelType: StatusPage,
      relation: "statusPages",
      relationColumn: new StatusPageAnnouncement().getTableColumnMetadata(
        "statusPages",
      ),
      teamIds: [],
    });

    expect(owned!.columnName).toBe(null);
    expect(sqlWithoutParameters(owned!.condition, "_id")).toBe(
      `(_id IN (SELECT "AnnouncementStatusPage"."announcementId" FROM "AnnouncementStatusPage" WHERE "AnnouncementStatusPage"."statusPageId" IN (${OWNED_PAGES})))`,
    );
  });

  it("a parent that takes its owners from another record reaches nothing", async () => {
    const query: any = await OwnedScopePermission.addOwnedParentsToQuery({
      modelType: StatusPageAnnouncement,
      query: {} as any,
      props: props,
      // Owned through its incident: no owner rows of its own.
      parentModelType: IncidentInternalNote,
      relation: "statusPages",
      relationColumn: new StatusPageAnnouncement().getTableColumnMetadata(
        "statusPages",
      ),
      teamIds: [],
    });

    expect(sqlWithoutParameters(query._id, "_id")).toBe("(_id = ?)");
    expect(Object.values(query._id.objectLiteralParameters)).toEqual([
      ObjectID.getZeroObjectID().toString(),
    ]);
  });
});
