import QueryHelper, {
  OwnedRecordIdsSelect,
  OwnerTablesOfKindColumns,
} from "../../../../Server/Types/Database/QueryHelper";
import ObjectID from "../../../../Types/ObjectID";
import { describe, expect, test } from "@jest/globals";
import { FindOperator } from "typeorm";

/*
 * THE SQL THE OWNED SCOPE NARROWS A QUERY BY (#12191): the records some
 * owners own, as one SELECT of their ids over the owner tables
 * (getOwnedRecordIdsSelect), and the conditions on a column naming records
 * (inOwnedRecords) and on a record linked to its parents through a join
 * table (linkedToOwnedRecords) that read it in the narrowed query's own
 * statement. OwnedRecordsInOneStatementPostgres runs them against Postgres,
 * beside the lists of ids they replace; this pins their shape:
 *
 *   - each owner table is read only for what it is asked: the people's
 *     table for the caller, the teams' table for the teams - one SELECT
 *     each, joined by UNION ALL, over every kind named;
 *   - only the owner rows of the request's project when one is named, never
 *     one marked deleted, never one naming no record;
 *   - no person and no team, or no kind, read nothing: no record, or only
 *     the ones a condition keeps besides (a project's own id, no parent);
 *   - every value is a bound parameter, every identifier quoted.
 */

const MONITORS: OwnerTablesOfKindColumns = {
  userTable: {
    tableName: "MonitorOwnerUser",
    resourceColumnName: "monitorId",
    ownerColumnName: "userId",
  },
  teamTable: {
    tableName: "MonitorOwnerTeam",
    resourceColumnName: "monitorId",
    ownerColumnName: "teamId",
  },
};

const SERVICES: OwnerTablesOfKindColumns = {
  userTable: {
    tableName: "ServiceOwnerUser",
    resourceColumnName: "serviceId",
    ownerColumnName: "userId",
  },
  teamTable: {
    tableName: "ServiceOwnerTeam",
    resourceColumnName: "serviceId",
    ownerColumnName: "teamId",
  },
};

const ADA: ObjectID = new ObjectID("0d4c9b2e-6a3f-4e1d-9b7a-2c5e8f1a3b60");
const SRE: ObjectID = new ObjectID("2f6ebd40-8c51-4a3f-9d9c-4e7a0b3c5d82");
const DBA: ObjectID = new ObjectID("7a1c2e3d-4b5f-4a6e-8d7c-9b0a1f2e3d4c");
const PROJECT: ObjectID = new ObjectID("9e8d7c6b-5a4f-4e3d-8c2b-1a0f9e8d7c6b");

// The alias TypeORM hands a condition in a SELECT, and the bare column.
const ALIAS: string = "TelemetryException.primaryEntityId";
const BARE_ALIAS: string = '"monitorId"';

// SQL, and the values its parameters are bound to by name.
interface Bound {
  sql: string;
  parameters: Record<string, unknown>;
}

// The SQL with each parameter named P1, P2, ... in the order it first appears.
function withNumberedParameters(bound: Bound): {
  sql: string;
  values: Array<unknown>;
} {
  const names: Array<string> = [];
  const sql: string = bound.sql.replace(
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
      return bound.parameters[name];
    }),
  };
}

function selectOf(data: {
  kinds?: Array<OwnerTablesOfKindColumns>;
  userId?: ObjectID | null;
  teamIds?: Array<ObjectID>;
  projectId?: ObjectID | null;
}): OwnedRecordIdsSelect | null {
  return QueryHelper.getOwnedRecordIdsSelect({
    kinds: data.kinds || [MONITORS],
    userId: data.userId,
    teamIds: data.teamIds || [],
    projectId: data.projectId,
  });
}

function sqlOf(
  condition: unknown,
  alias: string = ALIAS,
): { sql: string; values: Array<unknown> } {
  const operator: FindOperator<unknown> = condition as FindOperator<unknown>;

  expect(operator).toBeInstanceOf(FindOperator);
  expect(operator.type).toBe("raw");

  return withNumberedParameters({
    sql: String(operator.getSql!(alias)),
    parameters: (operator.objectLiteralParameters || {}) as Record<
      string,
      unknown
    >,
  });
}

const PEOPLE_OF_MONITORS: string =
  'SELECT "MonitorOwnerUser"."monitorId" FROM "MonitorOwnerUser" WHERE "MonitorOwnerUser"."userId" = :P1 AND "MonitorOwnerUser"."projectId" = :P2 AND "MonitorOwnerUser"."deletedAt" IS NULL AND "MonitorOwnerUser"."monitorId" IS NOT NULL';
const TEAMS_OF_MONITORS: string =
  'SELECT "MonitorOwnerTeam"."monitorId" FROM "MonitorOwnerTeam" WHERE "MonitorOwnerTeam"."teamId" IN (:...P3) AND "MonitorOwnerTeam"."projectId" = :P2 AND "MonitorOwnerTeam"."deletedAt" IS NULL AND "MonitorOwnerTeam"."monitorId" IS NOT NULL';

describe("QueryHelper.getOwnedRecordIdsSelect", () => {
  test("reads the people's table for the caller and the teams' table for the teams, in the project", () => {
    const owned: OwnedRecordIdsSelect = selectOf({
      userId: ADA,
      teamIds: [SRE, DBA],
      projectId: PROJECT,
    })!;

    expect(withNumberedParameters(owned)).toEqual({
      sql: `${PEOPLE_OF_MONITORS} UNION ALL ${TEAMS_OF_MONITORS}`,
      values: [
        ADA.toString(),
        PROJECT.toString(),
        [SRE.toString(), DBA.toString()],
      ],
    });
  });

  test("a caller on no team reads the people's table alone", () => {
    const owned: OwnedRecordIdsSelect = selectOf({
      userId: ADA,
      projectId: PROJECT,
    })!;

    expect(withNumberedParameters(owned)).toEqual({
      sql: 'SELECT "MonitorOwnerUser"."monitorId" FROM "MonitorOwnerUser" WHERE "MonitorOwnerUser"."userId" = :P1 AND "MonitorOwnerUser"."projectId" = :P2 AND "MonitorOwnerUser"."deletedAt" IS NULL AND "MonitorOwnerUser"."monitorId" IS NOT NULL',
      values: [ADA.toString(), PROJECT.toString()],
    });
  });

  test("a caller who is no person - an API key - reads the teams' table alone", () => {
    const owned: OwnedRecordIdsSelect = selectOf({
      userId: null,
      teamIds: [SRE],
      projectId: PROJECT,
    })!;

    expect(withNumberedParameters(owned)).toEqual({
      sql: 'SELECT "MonitorOwnerTeam"."monitorId" FROM "MonitorOwnerTeam" WHERE "MonitorOwnerTeam"."teamId" IN (:...P1) AND "MonitorOwnerTeam"."projectId" = :P2 AND "MonitorOwnerTeam"."deletedAt" IS NULL AND "MonitorOwnerTeam"."monitorId" IS NOT NULL',
      values: [[SRE.toString()], PROJECT.toString()],
    });
  });

  test("with no project named, the owner rows of every project count, as the owner tables were read", () => {
    const owned: OwnedRecordIdsSelect = selectOf({
      userId: ADA,
      teamIds: [SRE],
    })!;

    expect(owned.sql).not.toContain("projectId");
    expect(withNumberedParameters(owned).values).toEqual([
      ADA.toString(),
      [SRE.toString()],
    ]);
  });

  test("every kind a polymorphic key may name is read, each owner bound once", () => {
    const owned: OwnedRecordIdsSelect = selectOf({
      kinds: [MONITORS, SERVICES],
      userId: ADA,
      teamIds: [SRE],
      projectId: PROJECT,
    })!;

    const numbered: { sql: string; values: Array<unknown> } =
      withNumberedParameters(owned);

    expect(numbered.sql.split(" UNION ALL ")).toEqual([
      PEOPLE_OF_MONITORS,
      TEAMS_OF_MONITORS,
      PEOPLE_OF_MONITORS.replace(
        /MonitorOwnerUser/g,
        "ServiceOwnerUser",
      ).replace(/monitorId/g, "serviceId"),
      TEAMS_OF_MONITORS.replace(
        /MonitorOwnerTeam/g,
        "ServiceOwnerTeam",
      ).replace(/monitorId/g, "serviceId"),
    ]);
    expect(numbered.values).toEqual([
      ADA.toString(),
      PROJECT.toString(),
      [SRE.toString()],
    ]);
  });

  test("no person and no team, or no kind, read nothing", () => {
    expect(selectOf({ userId: null, teamIds: [], projectId: PROJECT })).toBe(
      null,
    );
    expect(
      selectOf({ kinds: [], userId: ADA, teamIds: [SRE], projectId: PROJECT }),
    ).toBe(null);
  });

  test("ids are bound as text, and owners given as text are taken as they are", () => {
    const owned: OwnedRecordIdsSelect = QueryHelper.getOwnedRecordIdsSelect({
      kinds: [MONITORS],
      userId: ADA.toString(),
      teamIds: [SRE.toString(), DBA],
      projectId: PROJECT.toString(),
    })!;

    for (const value of Object.values(owned.parameters)) {
      for (const each of Array.isArray(value) ? value : [value]) {
        expect(typeof each).toBe("string");
      }
    }

    expect(withNumberedParameters(owned).values).toEqual([
      ADA.toString(),
      PROJECT.toString(),
      [SRE.toString(), DBA.toString()],
    ]);
  });

  test("identifiers are quoted, and a quote in one doubled", () => {
    const owned: OwnedRecordIdsSelect = selectOf({
      kinds: [
        {
          userTable: {
            tableName: 'Odd"Owners',
            resourceColumnName: 'thing"Id',
            ownerColumnName: "userId",
          },
          teamTable: MONITORS.teamTable,
        },
      ],
      userId: ADA,
    })!;

    expect(owned.sql).toBe(
      'SELECT "Odd""Owners"."thing""Id" FROM "Odd""Owners" WHERE "Odd""Owners"."userId" = :' +
        Object.keys(owned.parameters)[0] +
        ' AND "Odd""Owners"."deletedAt" IS NULL AND "Odd""Owners"."thing""Id" IS NOT NULL',
    );
  });

  test("each SELECT binds fresh parameter names", () => {
    const first: OwnedRecordIdsSelect = selectOf({
      userId: ADA,
      teamIds: [SRE],
      projectId: PROJECT,
    })!;
    const second: OwnedRecordIdsSelect = selectOf({
      userId: ADA,
      teamIds: [SRE],
      projectId: PROJECT,
    })!;

    for (const name of Object.keys(first.parameters)) {
      expect(Object.keys(second.parameters)).not.toContain(name);
    }
  });
});

describe("QueryHelper.inOwnedRecords", () => {
  const owned: () => OwnedRecordIdsSelect = (): OwnedRecordIdsSelect => {
    return selectOf({ userId: ADA, teamIds: [SRE], projectId: PROJECT })!;
  };

  const SUBQUERY: string = `${PEOPLE_OF_MONITORS} UNION ALL ${TEAMS_OF_MONITORS}`;
  const OWNERS: Array<unknown> = [
    ADA.toString(),
    PROJECT.toString(),
    [SRE.toString()],
  ];

  test("keeps the rows whose column names a record the owners own, read in the same statement", () => {
    expect(sqlOf(QueryHelper.inOwnedRecords({ owned: owned() }))).toEqual({
      sql: `(${ALIAS} IN (${SUBQUERY}))`,
      values: OWNERS,
    });
  });

  test("with no parent, the rows naming none stay too", () => {
    expect(
      sqlOf(QueryHelper.inOwnedRecords({ owned: owned(), orNull: true })),
    ).toEqual({
      sql: `(${ALIAS} IN (${SUBQUERY}) OR ${ALIAS} IS NULL)`,
      values: OWNERS,
    });
  });

  test("ids kept besides - the project's own - are a list beside the subquery", () => {
    expect(
      sqlOf(
        QueryHelper.inOwnedRecords({
          owned: owned(),
          alsoIds: [PROJECT],
          orNull: true,
        }),
      ),
    ).toEqual({
      sql: `(${ALIAS} IN (${SUBQUERY}) OR ${ALIAS} IN (:...P4) OR ${ALIAS} IS NULL)`,
      values: [...OWNERS, [PROJECT.toString()]],
    });
  });

  test("reads the same with the bare column an UPDATE or a DELETE names", () => {
    expect(
      sqlOf(QueryHelper.inOwnedRecords({ owned: owned() }), BARE_ALIAS).sql,
    ).toBe(`(${BARE_ALIAS} IN (${SUBQUERY}))`);
  });

  test("nothing owned keeps no row - or only those kept besides", () => {
    expect(sqlOf(QueryHelper.inOwnedRecords({ owned: null }))).toEqual({
      sql: "TRUE = FALSE",
      values: [],
    });
    expect(
      sqlOf(QueryHelper.inOwnedRecords({ owned: null, orNull: true })),
    ).toEqual({ sql: `(${ALIAS} IS NULL)`, values: [] });
    expect(
      sqlOf(QueryHelper.inOwnedRecords({ owned: null, alsoIds: [PROJECT] })),
    ).toEqual({
      sql: `(${ALIAS} IN (:...P1))`,
      values: [[PROJECT.toString()]],
    });
    expect(
      sqlOf(
        QueryHelper.inOwnedRecords({
          owned: null,
          alsoIds: [PROJECT],
          orNull: true,
        }),
      ),
    ).toEqual({
      sql: `(${ALIAS} IN (:...P1) OR ${ALIAS} IS NULL)`,
      values: [[PROJECT.toString()]],
    });
  });
});

describe("QueryHelper.linkedToOwnedRecords", () => {
  const LINKS: {
    joinTableName: string;
    ownerColumnName: string;
    relationColumnName: string;
  } = {
    joinTableName: "StatusPageAnnouncementStatusPage",
    ownerColumnName: "statusPageAnnouncementId",
    relationColumnName: "statusPageId",
  };

  test("keeps the records linked to a parent the owners own, through the join table", () => {
    const owned: OwnedRecordIdsSelect = selectOf({
      userId: ADA,
      teamIds: [SRE],
      projectId: PROJECT,
    })!;

    expect(
      sqlOf(
        QueryHelper.linkedToOwnedRecords({ owned: owned, ...LINKS }),
        "StatusPageAnnouncement._id",
      ),
    ).toEqual({
      sql: `(StatusPageAnnouncement._id IN (SELECT "StatusPageAnnouncementStatusPage"."statusPageAnnouncementId" FROM "StatusPageAnnouncementStatusPage" WHERE "StatusPageAnnouncementStatusPage"."statusPageId" IN (${PEOPLE_OF_MONITORS} UNION ALL ${TEAMS_OF_MONITORS})))`,
      values: [ADA.toString(), PROJECT.toString(), [SRE.toString()]],
    });
  });

  test("nothing owned keeps no record", () => {
    expect(
      sqlOf(QueryHelper.linkedToOwnedRecords({ owned: null, ...LINKS })),
    ).toEqual({ sql: "TRUE = FALSE", values: [] });
  });

  test("the join table's identifiers are quoted", () => {
    const owned: OwnedRecordIdsSelect = selectOf({ userId: ADA })!;

    expect(
      sqlOf(
        QueryHelper.linkedToOwnedRecords({
          owned: owned,
          joinTableName: 'Odd"Links',
          ownerColumnName: 'record"Id',
          relationColumnName: 'parent"Id',
        }),
      ).sql,
    ).toContain(
      '(SELECT "Odd""Links"."record""Id" FROM "Odd""Links" WHERE "Odd""Links"."parent""Id" IN (SELECT ',
    );
  });
});

// What the scope sends Postgres: the owners, never the records they own.
describe("the records owned are never a list", () => {
  test("the condition binds the caller, the teams and the project alone", () => {
    const condition: FindOperator<unknown> = QueryHelper.inOwnedRecords({
      owned: selectOf({ userId: ADA, teamIds: [SRE, DBA], projectId: PROJECT }),
    }) as FindOperator<unknown>;

    expect(
      Object.values(condition.objectLiteralParameters || {})
        .flat()
        .sort(),
    ).toEqual(
      [ADA, SRE, DBA, PROJECT]
        .map((id: ObjectID): string => {
          return id.toString();
        })
        .sort(),
    );
  });
});
