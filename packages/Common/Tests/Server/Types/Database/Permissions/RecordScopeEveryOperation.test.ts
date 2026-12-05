import CallerPlan from "../../../../../Server/Utils/Billing/CallerPlan";
import DatabaseRequestType from "../../../../../Server/Types/BaseDatabase/DatabaseRequestType";
import ModelPermission from "../../../../../Server/Types/Database/Permissions/Index";
import AccessControlPermission from "../../../../../Server/Types/Database/Permissions/AccessControlPermission";
import BasePermission from "../../../../../Server/Types/Database/Permissions/BasePermission";
import DeletePermission from "../../../../../Server/Types/Database/Permissions/DeletePermission";
import UpdatePermission from "../../../../../Server/Types/Database/Permissions/UpdatePermission";
import ReadPermission, {
  CheckReadPermissionType,
} from "../../../../../Server/Types/Database/Permissions/ReadPermission";
import TenantPermission from "../../../../../Server/Types/Database/Permissions/TenantPermission";
import Query from "../../../../../Server/Types/Database/Query";
import Incident from "../../../../../Models/DatabaseModels/Incident";
import IncidentAlert from "../../../../../Models/DatabaseModels/IncidentAlert";
import IncidentInternalNote from "../../../../../Models/DatabaseModels/IncidentInternalNote";
import Label from "../../../../../Models/DatabaseModels/Label";
import DatabaseCommonInteractionProps from "../../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import PermissionScope from "../../../../../Types/Database/AccessControl/PermissionScope";
import NotAuthorizedException from "../../../../../Types/Exception/NotAuthorizedException";
import NotFoundException from "../../../../../Types/Exception/NotFoundException";
import Includes from "../../../../../Types/BaseDatabase/Includes";
import ObjectID from "../../../../../Types/ObjectID";
import Permission, {
  UserPermission,
  UserTenantAccessPermission,
} from "../../../../../Types/Permission";
import { PermissionHelper } from "../../../../../Types/PermissionHelper";
import UserType from "../../../../../Types/UserType";
import { withLabelJoinTables } from "../../../TestingUtils/LabelJoinTables";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { FindOperator } from "typeorm";
import PrivateRecordPermission from "../../../../../Server/Types/Database/Permissions/PrivateRecordPermission";

/*
 * A write of an incident, an alert or an episode - or of a part of one - is
 * narrowed to the teams that own it when the record is private
 * (PrivateRecordPermission), with a condition only SQL can answer. Its own
 * suites hold that rule (PrivateRecordPermission, PrivateRecordParts and
 * PrivateRecordOwnerTeamsPostgres); this one holds what the scope, labels
 * and blocks reach beside it, for records that are not private.
 */
beforeEach(() => {
  jest
    .spyOn(PrivateRecordPermission, "addPrivateRecordScopeToQuery")
    .mockImplementation(((_modelType: unknown, query: unknown): unknown => {
      return query;
    }) as never);
});

/*
 * ONE RULE FOR THE RECORDS A READ, AN UPDATE OR A DELETE REACHES
 * (BasePermission.addRecordScopeToQuery), asked with the permissions of the
 * operation at hand:
 *
 *   - a block with no labels on one of them takes the table away;
 *   - a block with labels leaves out the records carrying them, and the
 *     records of a label-less model that belong to such a record (an
 *     incident's internal notes);
 *   - grants limited to labels keep only the records carrying them, and the
 *     records of a label-less model whose records carry them;
 *   - in a read across projects, each project's rows are narrowed by that
 *     project's own rows, a few projects at a time;
 *   - a record checked by id is read in the caller's project only.
 *
 * The label join tables are named as a migrated database names them
 * (withLabelJoinTables); the conditions are checked as the SQL they become.
 */

type Operation =
  | DatabaseRequestType.Read
  | DatabaseRequestType.Update
  | DatabaseRequestType.Delete;

const OPERATIONS: Array<Operation> = [
  DatabaseRequestType.Read,
  DatabaseRequestType.Update,
  DatabaseRequestType.Delete,
];

// The operations that change records: a write needs a read.
const WRITES: Array<Operation> = [
  DatabaseRequestType.Update,
  DatabaseRequestType.Delete,
];

// The note permission each operation asks for.
const NOTE_PERMISSION: Record<Operation, Permission> = {
  [DatabaseRequestType.Read]: Permission.ReadIncidentInternalNote,
  [DatabaseRequestType.Update]: Permission.EditIncidentInternalNote,
  [DatabaseRequestType.Delete]: Permission.DeleteIncidentInternalNote,
};

const projectId: ObjectID = ObjectID.generate();
const secondProjectId: ObjectID = ObjectID.generate();
const productionLabelId: ObjectID = ObjectID.generate();
const stagingLabelId: ObjectID = ObjectID.generate();

const row: (
  permission: Permission,
  data?: {
    labelIds?: Array<ObjectID>;
    isBlock?: boolean;
    scope?: PermissionScope;
  },
) => UserPermission = (
  permission: Permission,
  data?: {
    labelIds?: Array<ObjectID>;
    isBlock?: boolean;
    scope?: PermissionScope;
  },
): UserPermission => {
  return {
    _type: "UserPermission",
    permission: permission,
    labelIds: data?.labelIds || [],
    isBlockPermission: Boolean(data?.isBlock),
    ...(data?.scope ? { scope: data.scope } : {}),
  };
};

const tenantPermission: (
  forProjectId: ObjectID,
  permissions: Array<UserPermission>,
) => UserTenantAccessPermission = (
  forProjectId: ObjectID,
  permissions: Array<UserPermission>,
): UserTenantAccessPermission => {
  return {
    _type: "UserTenantAccessPermission",
    projectId: forProjectId,
    permissions: permissions,
  };
};

// A member acting in one project with these permission rows.
const member: (
  permissions: Array<UserPermission>,
) => DatabaseCommonInteractionProps = (
  permissions: Array<UserPermission>,
): DatabaseCommonInteractionProps => {
  return {
    userId: ObjectID.generate(),
    userType: UserType.User,
    tenantId: projectId,
    userGlobalAccessPermission: {
      _type: "UserGlobalAccessPermission",
      projectIds: [projectId],
      globalPermissions: [Permission.Public, Permission.User],
    },
    userTenantAccessPermission: {
      [projectId.toString()]: tenantPermission(projectId, permissions),
    },
  };
};

// A member reading across projects, with each project's own rows.
const acrossProjects: (
  rowsByProject: Array<[ObjectID, Array<UserPermission>]>,
) => DatabaseCommonInteractionProps = (
  rowsByProject: Array<[ObjectID, Array<UserPermission>]>,
): DatabaseCommonInteractionProps => {
  return {
    userId: ObjectID.generate(),
    userType: UserType.User,
    isMultiTenantRequest: true,
    userGlobalAccessPermission: {
      _type: "UserGlobalAccessPermission",
      projectIds: rowsByProject.map(
        ([id]: [ObjectID, Array<UserPermission>]): ObjectID => {
          return id;
        },
      ),
      globalPermissions: [Permission.Public, Permission.User],
    },
    userTenantAccessPermission: Object.fromEntries(
      rowsByProject.map(
        ([id, permissions]: [ObjectID, Array<UserPermission>]): [
          string,
          UserTenantAccessPermission,
        ] => {
          return [id.toString(), tenantPermission(id, permissions)];
        },
      ),
    ),
  };
};

// The SQL a condition becomes, an AND of conditions joined.
const sqlOf: (condition: unknown, alias?: string) => string = (
  condition: unknown,
  alias: string = "key",
): string => {
  const operator: FindOperator<unknown> = condition as FindOperator<unknown>;

  expect(operator).toBeInstanceOf(FindOperator);

  if (operator.type === "and") {
    return (operator.value as unknown as Array<unknown>)
      .map((part: unknown): string => {
        return sqlOf(part, alias);
      })
      .join(" AND ");
  }

  if (operator.type === "equal") {
    return `${alias} = '${String(operator.value)}'`;
  }

  return (operator as unknown as { getSql: (alias: string) => string }).getSql(
    alias,
  );
};

// Every value a condition binds, an AND of conditions included.
const valuesOf: (condition: unknown) => Array<string> = (
  condition: unknown,
): Array<string> => {
  const operator: FindOperator<unknown> = condition as FindOperator<unknown>;

  if (operator.type === "and") {
    return (operator.value as unknown as Array<unknown>).flatMap(valuesOf);
  }

  if (operator.type === "equal") {
    return [String(operator.value)];
  }

  return Object.values(
    (
      operator as unknown as {
        objectLiteralParameters?: Record<string, unknown>;
      }
    ).objectLiteralParameters || {},
  )
    .flat()
    .map(String);
};

describe("the record rule on every operation", () => {
  beforeEach(() => {
    withLabelJoinTables();
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  describe("BasePermission.addRecordScopeToQuery", () => {
    test.each([
      ["a root caller", { isRoot: true }],
      ["a master admin", { isMasterAdmin: true }],
    ] as Array<[string, DatabaseCommonInteractionProps]>)(
      "leaves %s alone",
      async (_label: string, props: DatabaseCommonInteractionProps) => {
        for (const operation of OPERATIONS) {
          const query: Query<IncidentInternalNote> =
            await BasePermission.addRecordScopeToQuery(
              IncidentInternalNote,
              {},
              null,
              {
                ...member([
                  row(Permission.IncidentMember),
                  row(NOTE_PERMISSION[operation], { isBlock: true }),
                ]),
                ...props,
              },
              operation,
            );

          expect(query).toEqual({});
        }
      },
    );

    test("leaves a create alone: it names no record yet", async () => {
      const query: Query<IncidentInternalNote> =
        await BasePermission.addRecordScopeToQuery(
          IncidentInternalNote,
          {},
          null,
          member([
            row(Permission.IncidentMember),
            row(Permission.CreateIncidentInternalNote, { isBlock: true }),
          ]),
          DatabaseRequestType.Create,
        );

      expect(query).toEqual({});
    });

    test.each(OPERATIONS)(
      "a block with no labels on the %s permission takes the table away",
      async (operation: Operation) => {
        await expect(
          BasePermission.addRecordScopeToQuery(
            IncidentInternalNote,
            {},
            null,
            member([
              row(Permission.IncidentMember),
              row(NOTE_PERMISSION[operation], { isBlock: true }),
            ]),
            operation,
          ),
        ).rejects.toThrow(
          `because ${PermissionHelper.getTitle(NOTE_PERMISSION[operation])} is in your team's permission block list`,
        );
      },
    );

    test.each(WRITES)(
      "a block on the %s permission leaves the other operations alone",
      async (blocked: Operation) => {
        for (const operation of OPERATIONS) {
          if (operation === blocked) {
            continue;
          }

          const query: Query<IncidentInternalNote> =
            await BasePermission.addRecordScopeToQuery(
              IncidentInternalNote,
              {},
              null,
              member([
                row(Permission.IncidentMember),
                row(NOTE_PERMISSION[blocked], { isBlock: true }),
                row(NOTE_PERMISSION[blocked], {
                  isBlock: true,
                  labelIds: [productionLabelId],
                }),
              ]),
              operation,
            );

          expect(query).toEqual({});
        }
      },
    );

    /*
     * A WRITE NEEDS A READ: a block on reading notes takes changing and
     * deleting them away too, and a block with labels on reading them leaves
     * the same notes out of a write as out of a read.
     */
    test.each(WRITES)(
      "a block with no labels on the read permission takes a %s away too",
      async (operation: Operation) => {
        await expect(
          BasePermission.addRecordScopeToQuery(
            IncidentInternalNote,
            {},
            null,
            member([
              row(Permission.IncidentMember),
              row(Permission.ReadIncidentInternalNote, { isBlock: true }),
            ]),
            operation,
          ),
        ).rejects.toThrow(
          new NotAuthorizedException(
            `You are not authorized to ${operation} Incident Internal Note because you may not read it: Read Incident Internal Note is in your team's permission block list.`,
          ),
        );
      },
    );

    test.each(WRITES)(
      "a block with labels on the read permission leaves the same notes out of a %s",
      async (operation: Operation) => {
        const query: Query<IncidentInternalNote> =
          await BasePermission.addRecordScopeToQuery(
            IncidentInternalNote,
            {},
            null,
            member([
              row(Permission.IncidentMember),
              row(Permission.ReadIncidentInternalNote, {
                isBlock: true,
                labelIds: [productionLabelId],
              }),
            ]),
            operation,
          );

        expect(sqlOf(query.incidentId, "note.incidentId")).toContain(
          'note.incidentId NOT IN (SELECT "IncidentLabel"."incidentId" FROM "IncidentLabel"',
        );
        expect(valuesOf(query.incidentId)).toEqual([
          productionLabelId.toString(),
        ]);
      },
    );

    test("the labels a write's blocks and its read's blocks take away are left out in one condition", async () => {
      const query: Query<IncidentInternalNote> =
        await BasePermission.addRecordScopeToQuery(
          IncidentInternalNote,
          {},
          null,
          member([
            row(Permission.IncidentMember),
            row(Permission.ReadIncidentInternalNote, {
              isBlock: true,
              labelIds: [productionLabelId],
            }),
            row(Permission.EditIncidentInternalNote, {
              isBlock: true,
              labelIds: [stagingLabelId, productionLabelId],
            }),
          ]),
          DatabaseRequestType.Update,
        );

      expect((query.incidentId as FindOperator<unknown>).type).not.toBe("and");
      expect(valuesOf(query.incidentId).sort()).toEqual(
        [productionLabelId.toString(), stagingLabelId.toString()].sort(),
      );
    });

    /*
     * A write reaches only what the caller may read: an edit broader than
     * the read stops at the read's labels, and a read broader than the edit
     * adds nothing to it.
     */
    test("an edit broader than the read keeps to the notes the caller may read", async () => {
      for (const operation of [
        DatabaseRequestType.Update,
        DatabaseRequestType.Delete,
      ] as Array<Operation>) {
        const query: Query<IncidentInternalNote> =
          await BasePermission.addRecordScopeToQuery(
            IncidentInternalNote,
            {},
            null,
            member([
              row(Permission.ReadProjectIncident),
              row(Permission.ReadIncidentInternalNote, {
                labelIds: [productionLabelId],
                scope: PermissionScope.Labels,
              }),
              row(NOTE_PERMISSION[operation]),
            ]),
            operation,
          );

        // The read's labels, on the note's id; nothing of the write's own.
        expect(valuesOf(query._id)).toEqual([productionLabelId.toString()]);
        expect(sqlOf(query._id, "note._id")).toContain(
          'OR "note"."incidentId" IN (SELECT "IncidentLabel"."incidentId" FROM "IncidentLabel"',
        );
      }
    });

    test("a read broader than the edit adds nothing to the edit's own labels", async () => {
      const query: Query<IncidentInternalNote> =
        await BasePermission.addRecordScopeToQuery(
          IncidentInternalNote,
          {},
          null,
          member([
            row(Permission.ReadProjectIncident),
            row(Permission.ReadIncidentInternalNote, {
              labelIds: [productionLabelId, stagingLabelId],
              scope: PermissionScope.Labels,
            }),
            row(Permission.EditIncidentInternalNote, {
              labelIds: [productionLabelId],
              scope: PermissionScope.Labels,
            }),
          ]),
          DatabaseRequestType.Update,
        );

      expect(valuesOf(query._id)).toEqual([productionLabelId.toString()]);
    });

    test("an edit and a read limited to different labels both hold", async () => {
      const query: Query<IncidentInternalNote> =
        await BasePermission.addRecordScopeToQuery(
          IncidentInternalNote,
          {},
          null,
          member([
            row(Permission.ReadProjectIncident),
            row(Permission.ReadIncidentInternalNote, {
              labelIds: [stagingLabelId],
              scope: PermissionScope.Labels,
            }),
            row(Permission.EditIncidentInternalNote, {
              labelIds: [productionLabelId],
              scope: PermissionScope.Labels,
            }),
          ]),
          DatabaseRequestType.Update,
        );

      expect((query._id as unknown as FindOperator<unknown>).type).toBe("and");
      expect(valuesOf(query._id).sort()).toEqual(
        [productionLabelId.toString(), stagingLabelId.toString()].sort(),
      );
    });

    test.each(WRITES)(
      "a caller who may read no note is refused a %s, whatever they may write",
      async (operation: Operation) => {
        await expect(
          BasePermission.addRecordScopeToQuery(
            IncidentInternalNote,
            {},
            null,
            member([
              row(Permission.ReadProjectIncident),
              row(NOTE_PERMISSION[operation]),
            ]),
            operation,
          ),
        ).rejects.toThrow(
          `You do not have permission to ${operation} incident internal notes: changing or deleting a record needs permission to read it too.`,
        );
      },
    );

    /*
     * A record read through another one is reached only through a parent the
     * caller may read: a permission on notes alone reaches no note.
     */
    test.each(OPERATIONS)(
      "a caller who may read no incident reaches no note on a %s",
      async (operation: Operation) => {
        await expect(
          BasePermission.addRecordScopeToQuery(
            IncidentInternalNote,
            {},
            null,
            member([
              row(Permission.ReadIncidentInternalNote),
              row(NOTE_PERMISSION[operation]),
            ]),
            operation,
          ),
        ).rejects.toThrow(
          `You do not have permissions to ${operation} Incident Internal Note. It is read through its Incident, and you need one of these permissions to read Incidents:`,
        );
      },
    );

    test.each(OPERATIONS)(
      "a block with no labels on reading incidents takes the notes away on a %s",
      async (operation: Operation) => {
        await expect(
          BasePermission.addRecordScopeToQuery(
            IncidentInternalNote,
            {},
            null,
            member([
              row(Permission.ReadProjectIncident),
              row(Permission.ReadIncidentInternalNote),
              row(NOTE_PERMISSION[operation]),
              row(Permission.ReadProjectIncident, { isBlock: true }),
            ]),
            operation,
          ),
        ).rejects.toThrow("It is read through its Incident");
      },
    );

    test.each(OPERATIONS)(
      "a block with labels on reading incidents leaves out their notes on a %s",
      async (operation: Operation) => {
        const query: Query<IncidentInternalNote> =
          await BasePermission.addRecordScopeToQuery(
            IncidentInternalNote,
            {},
            null,
            member([
              row(Permission.ReadProjectIncident),
              row(Permission.ReadIncidentInternalNote),
              row(NOTE_PERMISSION[operation]),
              row(Permission.ReadProjectIncident, {
                isBlock: true,
                labelIds: [stagingLabelId],
              }),
            ]),
            operation,
          );

        expect(sqlOf(query.incidentId, "note.incidentId")).toContain(
          'note.incidentId NOT IN (SELECT "IncidentLabel"."incidentId" FROM "IncidentLabel"',
        );
        expect(valuesOf(query.incidentId)).toEqual([stagingLabelId.toString()]);
      },
    );

    test("a block on a role asked of both the note and its incident is left out once", async () => {
      const query: Query<IncidentInternalNote> =
        await BasePermission.addRecordScopeToQuery(
          IncidentInternalNote,
          {},
          null,
          member([
            row(Permission.IncidentMember),
            row(Permission.IncidentMember, {
              isBlock: true,
              labelIds: [stagingLabelId],
            }),
          ]),
          DatabaseRequestType.Read,
        );

      expect(valuesOf(query.incidentId)).toEqual([stagingLabelId.toString()]);
    });

    test.each(OPERATIONS)(
      "a block with labels on the %s permission leaves out the notes of incidents carrying them",
      async (operation: Operation) => {
        const query: Query<IncidentInternalNote> =
          await BasePermission.addRecordScopeToQuery(
            IncidentInternalNote,
            {},
            null,
            member([
              row(Permission.IncidentMember),
              row(NOTE_PERMISSION[operation], {
                isBlock: true,
                labelIds: [productionLabelId],
              }),
            ]),
            operation,
          );

        const sql: string = sqlOf(query.incidentId, "note.incidentId");

        expect(sql).toContain(
          'note.incidentId NOT IN (SELECT "IncidentLabel"."incidentId" FROM "IncidentLabel"',
        );
        expect(valuesOf(query.incidentId)).toEqual([
          productionLabelId.toString(),
        ]);
      },
    );

    test.each(OPERATIONS)(
      "a block with labels on the %s permission leaves out the incidents carrying them",
      async (operation: Operation) => {
        const incidentPermission: Record<Operation, Permission> = {
          [DatabaseRequestType.Read]: Permission.ReadProjectIncident,
          [DatabaseRequestType.Update]: Permission.EditProjectIncident,
          [DatabaseRequestType.Delete]: Permission.DeleteProjectIncident,
        };

        const query: Query<Incident> =
          await BasePermission.addRecordScopeToQuery(
            Incident,
            {},
            null,
            member([
              row(Permission.IncidentMember),
              row(incidentPermission[operation], {
                isBlock: true,
                labelIds: [productionLabelId],
              }),
            ]),
            operation,
          );

        expect(sqlOf(query._id, "incident._id")).toContain(
          'incident._id NOT IN (SELECT "IncidentLabel"."incidentId" FROM "IncidentLabel"',
        );
        expect(valuesOf(query._id)).toEqual([productionLabelId.toString()]);
      },
    );

    test.each(OPERATIONS)(
      "grants limited to labels keep only the notes of incidents carrying them, on %s",
      async (operation: Operation) => {
        const query: Query<IncidentInternalNote> =
          await BasePermission.addRecordScopeToQuery(
            IncidentInternalNote,
            {},
            null,
            member([
              row(Permission.IncidentMember, {
                labelIds: [productionLabelId, stagingLabelId],
                scope: PermissionScope.Labels,
              }),
            ]),
            operation,
          );

        /*
         * One condition on the note's id, over every record it names: it
         * stays when it names none, or when its incident carries a label.
         */
        const sql: string = sqlOf(query._id, "note._id");

        expect(sql).toContain('("note"."incidentId" IS NULL)');
        expect(sql).toContain(
          'OR "note"."incidentId" IN (SELECT "IncidentLabel"."incidentId" FROM "IncidentLabel"',
        );
        // The key itself is left as the caller named it: not at all.
        expect(query.incidentId).toBeUndefined();

        const labels: Array<string> = [
          productionLabelId.toString(),
          stagingLabelId.toString(),
        ].sort();

        if (operation === DatabaseRequestType.Read) {
          expect(valuesOf(query._id).sort()).toEqual(labels);

          // And the incident it is read through carries one of them.
          expect(
            (
              (query as unknown as { incident: { labels: Array<ObjectID> } })
                .incident.labels || []
            )
              .map(String)
              .sort(),
          ).toEqual(labels);
        } else {
          /*
           * A write asks for the incident it is read through on the note's
           * id as well, and leaves the relation as the caller sent it.
           */
          expect(valuesOf(query._id).sort()).toEqual(
            [...labels, ...labels].sort(),
          );
          expect(
            (query as unknown as { incident?: unknown }).incident,
          ).toBeUndefined();
        }
      },
    );

    test("a grant over the project narrows nothing, whatever other grants are limited to", async () => {
      for (const operation of OPERATIONS) {
        const query: Query<IncidentInternalNote> =
          await BasePermission.addRecordScopeToQuery(
            IncidentInternalNote,
            {},
            null,
            member([
              row(Permission.IncidentMember),
              row(Permission.IncidentViewer, {
                labelIds: [productionLabelId],
                scope: PermissionScope.Labels,
              }),
            ]),
            operation,
          );

        expect(query.incidentId).toBeUndefined();
        expect(query._id).toBeUndefined();
      }
    });

    test("a grant limited to labels keeps the caller's own filter on the id next to the rule", async () => {
      const noteId: string = ObjectID.generate().toString();

      const query: Query<IncidentInternalNote> =
        await BasePermission.addRecordScopeToQuery(
          IncidentInternalNote,
          { _id: noteId } as Query<IncidentInternalNote>,
          null,
          member([
            row(Permission.IncidentMember, {
              labelIds: [productionLabelId],
              scope: PermissionScope.Labels,
            }),
          ]),
          DatabaseRequestType.Delete,
        );

      expect((query._id as unknown as FindOperator<unknown>).type).toBe("and");
      expect(sqlOf(query._id, "note._id")).toContain(`note._id = '${noteId}'`);
      // The note's own label rule, then the incident it is read through.
      expect(valuesOf(query._id)).toEqual([
        noteId,
        productionLabelId.toString(),
        productionLabelId.toString(),
      ]);
    });

    test("keeps the caller's own filter on the key next to the rule", async () => {
      const incidentId: string = ObjectID.generate().toString();

      const query: Query<IncidentInternalNote> =
        await BasePermission.addRecordScopeToQuery(
          IncidentInternalNote,
          { incidentId: incidentId } as Query<IncidentInternalNote>,
          null,
          member([
            row(Permission.IncidentMember),
            row(Permission.EditIncidentInternalNote, {
              isBlock: true,
              labelIds: [productionLabelId],
            }),
          ]),
          DatabaseRequestType.Update,
        );

      expect((query.incidentId as FindOperator<unknown>).type).toBe("and");
      expect(valuesOf(query.incidentId)).toEqual([
        incidentId,
        productionLabelId.toString(),
      ]);
    });
  });

  describe("DeletePermission.checkDeletePermission", () => {
    test("narrows a delete by the record rule of a delete", async () => {
      const recordScope: ReturnType<typeof jest.spyOn> = jest.spyOn(
        BasePermission,
        "addRecordScopeToQuery",
      );

      const query: Query<IncidentInternalNote> =
        await DeletePermission.checkDeletePermission(
          IncidentInternalNote,
          {},
          member([
            row(Permission.IncidentMember),
            row(Permission.DeleteIncidentInternalNote, {
              isBlock: true,
              labelIds: [productionLabelId],
            }),
          ]),
        );

      expect(recordScope).toHaveBeenCalledWith(
        IncidentInternalNote,
        expect.anything(),
        null,
        expect.anything(),
        DatabaseRequestType.Delete,
      );
      expect(String(query.projectId)).toBe(projectId.toString());
      expect(sqlOf(query.incidentId, "note.incidentId")).toContain(
        "note.incidentId NOT IN",
      );
    });

    test("a block with no labels on the delete permission refuses a delete by query", async () => {
      await expect(
        DeletePermission.checkDeletePermission(
          IncidentInternalNote,
          {},
          member([
            row(Permission.IncidentMember),
            row(Permission.DeleteIncidentInternalNote, { isBlock: true }),
          ]),
        ),
      ).rejects.toThrow(NotAuthorizedException);
    });

    test("grants limited to labels narrow a delete as they narrow a read", async () => {
      const query: Query<Incident> =
        await DeletePermission.checkDeletePermission(
          Incident,
          {},
          member([
            row(Permission.IncidentMember, {
              labelIds: [productionLabelId],
              scope: PermissionScope.Labels,
            }),
          ]),
        );

      /*
       * The incidents the label join table links to the label: a condition
       * on the incident's own id, never a filter through its labels (#8113).
       */
      expect((query as unknown as { labels?: unknown }).labels).toBeUndefined();
      expect(valuesOf(query._id)).toEqual([productionLabelId.toString()]);
      expect(sqlOf(query._id, "incident._id")).toContain(
        'incident._id IN (SELECT "IncidentLabel"."incidentId" FROM "IncidentLabel"',
      );
    });
  });

  /*
   * A RECORD READ THROUGH ITS PARENT (an incident's note) keeps to the
   * incidents the caller may read, on an update and a delete as on a read.
   * An update also keeps to the incidents the caller may edit, as it always
   * has; a delete weighs no delete grant on incidents - deleting a note is
   * the note's own permission. A write's conditions sit on the note's own
   * id, beside whatever the caller filtered on.
   */
  describe("a record read through its parent, changed or deleted", () => {
    type Write = {
      noteQuery: (
        props: DatabaseCommonInteractionProps,
        query?: Query<IncidentInternalNote>,
      ) => Promise<Query<IncidentInternalNote>>;
      notePermission: Permission;
    };

    const update: Write = {
      noteQuery: (
        props: DatabaseCommonInteractionProps,
        query?: Query<IncidentInternalNote>,
      ): Promise<Query<IncidentInternalNote>> => {
        return UpdatePermission.getUpdatableQuery(
          IncidentInternalNote,
          query || {},
          props,
        );
      },
      notePermission: Permission.EditIncidentInternalNote,
    };

    const remove: Write = {
      noteQuery: (
        props: DatabaseCommonInteractionProps,
        query?: Query<IncidentInternalNote>,
      ): Promise<Query<IncidentInternalNote>> => {
        return DeletePermission.checkDeletePermission(
          IncidentInternalNote,
          query || {},
          props,
        );
      },
      notePermission: Permission.DeleteIncidentInternalNote,
    };

    // The write's conditions on the note's id: the labels each binds.
    const idConditionValuesOf: (
      query: Query<IncidentInternalNote>,
    ) => Array<string> = (
      query: Query<IncidentInternalNote>,
    ): Array<string> => {
      const idFilter: unknown = (query as Record<string, unknown>)["_id"];

      return idFilter === undefined ? [] : valuesOf(idFilter);
    };

    test.each([
      ["an update", update],
      ["a delete", remove],
    ] as Array<[string, Write]>)(
      "%s of a note reaches only the incidents the caller may read",
      async (_label: string, write: Write) => {
        const query: Query<IncidentInternalNote> = await write.noteQuery(
          member([
            row(Permission.ReadProjectIncident, {
              labelIds: [productionLabelId],
              scope: PermissionScope.Labels,
            }),
            row(Permission.ReadIncidentInternalNote),
            row(write.notePermission),
          ]),
        );

        expect(idConditionValuesOf(query)).toEqual([
          productionLabelId.toString(),
        ]);
        expect(
          sqlOf((query as Record<string, unknown>)["_id"], "note._id"),
        ).toContain(
          '"note"."incidentId" IN (SELECT "IncidentLabel"."incidentId" FROM "IncidentLabel"',
        );
        // The relation itself is left as the caller sent it.
        expect((query as Record<string, unknown>)["incident"]).toBeUndefined();
      },
    );

    test("a delete of a note is not narrowed by the incident's delete grants", async () => {
      const query: Query<IncidentInternalNote> = await remove.noteQuery(
        member([
          row(Permission.ReadProjectIncident),
          row(Permission.DeleteProjectIncident, {
            labelIds: [productionLabelId],
            scope: PermissionScope.Labels,
          }),
          row(Permission.ReadIncidentInternalNote),
          row(Permission.DeleteIncidentInternalNote),
        ]),
      );

      expect((query as Record<string, unknown>)["incident"]).toBeUndefined();
      expect((query as Record<string, unknown>)["_id"]).toBeUndefined();
      expect(String(query.projectId)).toBe(projectId.toString());
    });

    test("an update of a note keeps to the incidents the caller may edit, as it always has", async () => {
      const query: Query<IncidentInternalNote> = await update.noteQuery(
        member([
          row(Permission.ReadProjectIncident),
          row(Permission.EditProjectIncident, {
            labelIds: [productionLabelId],
            scope: PermissionScope.Labels,
          }),
          row(Permission.ReadIncidentInternalNote),
          row(Permission.EditIncidentInternalNote),
        ]),
      );

      expect(idConditionValuesOf(query)).toEqual([
        productionLabelId.toString(),
      ]);
    });

    test("an update of a note keeps to the incidents the caller may both read and edit, each on its own", async () => {
      const query: Query<IncidentInternalNote> = await update.noteQuery(
        member([
          row(Permission.ReadProjectIncident, {
            labelIds: [productionLabelId],
            scope: PermissionScope.Labels,
          }),
          row(Permission.EditProjectIncident, {
            labelIds: [stagingLabelId],
            scope: PermissionScope.Labels,
          }),
          row(Permission.ReadIncidentInternalNote),
          row(Permission.EditIncidentInternalNote),
        ]),
      );

      // One condition for the labels the caller may edit, one for those they may read.
      expect(idConditionValuesOf(query)).toEqual([
        stagingLabelId.toString(),
        productionLabelId.toString(),
      ]);
    });

    test("an update limited to the same labels for reading and editing asks once", async () => {
      const query: Query<IncidentInternalNote> = await update.noteQuery(
        member([
          row(Permission.IncidentMember, {
            labelIds: [productionLabelId],
            scope: PermissionScope.Labels,
          }),
        ]),
      );

      const values: Array<string> = idConditionValuesOf(query);

      // The note grant's own label rule and the incident's: one each.
      expect(
        values.filter((value: string): boolean => {
          return value === productionLabelId.toString();
        }),
      ).toHaveLength(2);
    });

    test.each([
      ["an update", update],
      ["a delete", remove],
    ] as Array<[string, Write]>)(
      "%s of the notes of one incident keeps the caller's own filter beside the rule",
      async (_label: string, write: Write) => {
        const incidentId: ObjectID = ObjectID.generate();

        const query: Query<IncidentInternalNote> = await write.noteQuery(
          member([
            row(Permission.ReadProjectIncident, {
              labelIds: [productionLabelId],
              scope: PermissionScope.Labels,
            }),
            row(Permission.ReadIncidentInternalNote),
            row(write.notePermission),
          ]),
          {
            incident: new Includes([incidentId]),
          } as unknown as Query<IncidentInternalNote>,
        );

        // The incident asked for, on the note's key...
        expect(JSON.stringify(query)).toContain(incidentId.toString());
        // ...and the incidents the caller may read, on the note's id.
        expect(idConditionValuesOf(query)).toEqual([
          productionLabelId.toString(),
        ]);
      },
    );
  });

  /*
   * A model whose shipped readers do not read the record it is read through
   * (CanAccessIfCanReadOn's isParentReadOptional): an alert responder reads
   * which incidents their alerts are linked to without reading incidents. A
   * caller who may read some incidents reads the links of those, and a block
   * on reading incidents still takes the links away.
   */
  describe("a record read through another one, reading which is optional", () => {
    test("a caller who may read no incident reads the links by the link's own rule", async () => {
      const query: Query<IncidentAlert> =
        await BasePermission.addRecordScopeToQuery(
          IncidentAlert,
          {},
          null,
          member([row(Permission.AlertMember)]),
          DatabaseRequestType.Read,
        );

      expect(query).toEqual({});
    });

    test("a caller who may read some incidents reads the links of those incidents", async () => {
      const query: Query<IncidentAlert> =
        await BasePermission.addRecordScopeToQuery(
          IncidentAlert,
          {},
          null,
          member([
            row(Permission.AlertMember),
            row(Permission.ReadProjectIncident, {
              labelIds: [productionLabelId],
              scope: PermissionScope.Labels,
            }),
          ]),
          DatabaseRequestType.Read,
        );

      // A read names the incidents it reaches through the relation.
      expect((query as Record<string, unknown>)["incident"]).toEqual({
        labels: [productionLabelId],
      });
      expect((query as Record<string, unknown>)["_id"]).toBeUndefined();
    });

    test("a block with no labels on reading incidents still takes the links away", async () => {
      const refusal: Promise<Query<IncidentAlert>> =
        BasePermission.addRecordScopeToQuery(
          IncidentAlert,
          {},
          null,
          member([
            row(Permission.AlertMember),
            row(Permission.ReadProjectIncident, { isBlock: true }),
          ]),
          DatabaseRequestType.Read,
        );

      await expect(refusal).rejects.toThrow(
        "You are not authorized to read Incident Alert. It is read through its Incident, and Read Incident is in your team's permission block list.",
      );
    });
  });

  describe("DeletePermission.checkDeletePermission, as root", () => {
    test("a root delete keeps to the request's project only", async () => {
      const recordScope: ReturnType<typeof jest.spyOn> = jest.spyOn(
        BasePermission,
        "addRecordScopeToQuery",
      );

      const query: Query<IncidentInternalNote> =
        await DeletePermission.checkDeletePermission(
          IncidentInternalNote,
          {},
          { isRoot: true, tenantId: projectId },
        );

      expect(recordScope).not.toHaveBeenCalled();
      expect(String(query.projectId)).toBe(projectId.toString());
    });
  });

  describe("a read across projects", () => {
    const readIncidents: (
      props: DatabaseCommonInteractionProps,
    ) => Promise<Array<Query<Incident>>> = async (
      props: DatabaseCommonInteractionProps,
    ): Promise<Array<Query<Incident>>> => {
      const result: CheckReadPermissionType<Incident> =
        await ModelPermission.checkReadQueryPermission(
          Incident,
          {},
          { _id: true, title: true },
          props,
        );

      return result.query as unknown as Array<Query<Incident>>;
    };

    const queryOf: (
      queries: Array<Query<Incident>>,
      forProjectId: ObjectID,
    ) => Query<Incident> | undefined = (
      queries: Array<Query<Incident>>,
      forProjectId: ObjectID,
    ): Query<Incident> | undefined => {
      return queries.find((query: Query<Incident>): boolean => {
        return valuesOf(query.projectId).includes(forProjectId.toString());
      });
    };

    test("narrows each project's rows by that project's own blocks", async () => {
      const queries: Array<Query<Incident>> = await readIncidents(
        acrossProjects([
          [
            projectId,
            [
              row(Permission.IncidentMember),
              row(Permission.ReadProjectIncident, {
                isBlock: true,
                labelIds: [productionLabelId],
              }),
            ],
          ],
          [secondProjectId, [row(Permission.IncidentMember)]],
        ]),
      );

      expect(queries).toHaveLength(2);
      expect(valuesOf(queryOf(queries, projectId)!._id)).toEqual([
        productionLabelId.toString(),
      ]);
      expect(queryOf(queries, secondProjectId)!._id).toBeUndefined();
    });

    test("narrows each project's rows by that project's own grants", async () => {
      const queries: Array<Query<Incident>> = await readIncidents(
        acrossProjects([
          [projectId, [row(Permission.IncidentMember)]],
          [
            secondProjectId,
            [
              row(Permission.IncidentMember, {
                labelIds: [stagingLabelId],
                scope: PermissionScope.Labels,
              }),
            ],
          ],
        ]),
      );

      expect(queryOf(queries, projectId)!._id).toBeUndefined();
      // A condition on the incident's id, bound to the project's own label.
      expect(
        (queryOf(queries, secondProjectId) as unknown as { labels?: unknown })
          .labels,
      ).toBeUndefined();
      expect(valuesOf(queryOf(queries, secondProjectId)!._id)).toEqual([
        stagingLabelId.toString(),
      ]);
    });

    test("leaves out a project whose block refuses the read, and reads the others", async () => {
      const queries: Array<Query<Incident>> = await readIncidents(
        acrossProjects([
          [
            projectId,
            [
              row(Permission.IncidentMember),
              row(Permission.ReadProjectIncident, { isBlock: true }),
            ],
          ],
          [secondProjectId, [row(Permission.IncidentMember)]],
        ]),
      );

      expect(queries).toHaveLength(1);
      expect(valuesOf(queries[0]!.projectId)).toEqual([
        secondProjectId.toString(),
      ]);
    });

    test("refuses the read when every project refuses it", async () => {
      await expect(
        readIncidents(
          acrossProjects([
            [
              projectId,
              [
                row(Permission.IncidentMember),
                row(Permission.ReadProjectIncident, { isBlock: true }),
              ],
            ],
            [
              secondProjectId,
              [
                row(Permission.IncidentMember),
                row(Permission.ReadProjectIncident, { isBlock: true }),
              ],
            ],
          ]),
        ),
      ).rejects.toThrow(NotAuthorizedException);
    });

    test("works the projects out a few at a time, every one of them", async () => {
      const projectIds: Array<ObjectID> = Array.from(
        { length: 11 },
        (): ObjectID => {
          return ObjectID.generate();
        },
      );

      let inFlight: number = 0;
      let mostInFlight: number = 0;

      const withPlanFor: typeof CallerPlan.withPlanFor =
        CallerPlan.withPlanFor.bind(CallerPlan);

      jest
        .spyOn(CallerPlan, "withPlanFor")
        .mockImplementation(
          async (
            data: Parameters<typeof CallerPlan.withPlanFor>[0],
          ): Promise<DatabaseCommonInteractionProps> => {
            inFlight++;
            mostInFlight = Math.max(mostInFlight, inFlight);

            await new Promise<void>((resolve: () => void) => {
              setTimeout(resolve, 5);
            });

            inFlight--;

            return await withPlanFor(data);
          },
        );

      const queries: Array<Query<Incident>> = await readIncidents(
        acrossProjects(
          projectIds.map((id: ObjectID): [ObjectID, Array<UserPermission>] => {
            return [id, [row(Permission.IncidentMember)]];
          }),
        ),
      );

      expect(queries).toHaveLength(projectIds.length);
      expect(mostInFlight).toBeGreaterThan(1);
      expect(mostInFlight).toBeLessThanOrEqual(
        TenantPermission.PROJECT_CONCURRENCY,
      );
    });
  });

  describe("a record checked by id", () => {
    const labelOf: (id: ObjectID, name: string) => Label = (
      id: ObjectID,
      name: string,
    ): Label => {
      const label: Label = new Label();
      label.id = id;
      label.name = name;
      return label;
    };

    const incidentIn: (
      inProjectId: ObjectID,
      labels: Array<Label>,
    ) => Incident = (inProjectId: ObjectID, labels: Array<Label>): Incident => {
      const incident: Incident = new Incident();
      incident.id = ObjectID.generate();
      incident.projectId = inProjectId;
      incident.labels = labels;
      return incident;
    };

    const noteIn: (inProjectId: ObjectID) => IncidentInternalNote = (
      inProjectId: ObjectID,
    ): IncidentInternalNote => {
      const note: IncidentInternalNote = new IncidentInternalNote();
      note.id = ObjectID.generate();
      note.projectId = inProjectId;
      return note;
    };

    test("another project's record is answered like a missing one, its labels unnamed", async () => {
      const otherProjectRecord: Incident = incidentIn(ObjectID.generate(), [
        labelOf(ObjectID.generate(), "Unrelated label name"),
      ]);

      for (const check of [
        (): Promise<void> => {
          return AccessControlPermission.checkAccessControlPermissionByModel({
            fetchModelWithAccessControlIds: async (): Promise<Incident> => {
              return otherProjectRecord;
            },
            modelType: Incident,
            props: member([
              row(Permission.IncidentMember, {
                labelIds: [productionLabelId],
                scope: PermissionScope.Labels,
              }),
            ]),
            type: DatabaseRequestType.Update,
          });
        },
        (): Promise<void> => {
          return AccessControlPermission.checkAccessControlBlockPermissionByModel(
            {
              fetchModelWithAccessControlIds: async (): Promise<Incident> => {
                return otherProjectRecord;
              },
              modelType: Incident,
              props: member([
                row(Permission.IncidentMember),
                row(Permission.DeleteProjectIncident, {
                  isBlock: true,
                  labelIds: [productionLabelId],
                }),
              ]),
              type: DatabaseRequestType.Delete,
            },
          );
        },
      ]) {
        const error: unknown = await check().catch((caught: unknown) => {
          return caught;
        });

        expect(error).toBeInstanceOf(NotFoundException);
        expect((error as Error).message).toBe("Incident not found.");
        expect((error as Error).message).not.toContain("Unrelated label name");
      }
    });

    /*
     * A WRITE NEEDS A READ, by id: a record the caller may not read is
     * answered as missing - its labels neither weighed nor named - and one
     * they may read but not change is refused, saying why.
     */
    test("an incident the caller may not read is answered as missing on an update or a delete, its labels unnamed", async () => {
      const stagingIncident: Incident = incidentIn(projectId, [
        labelOf(stagingLabelId, "Staging label name"),
      ]);

      for (const type of [
        DatabaseRequestType.Update,
        DatabaseRequestType.Delete,
      ]) {
        const error: unknown = await AccessControlPermission.checkRecordByModel(
          {
            fetchModelWithAccessControlIds: async (): Promise<Incident> => {
              return stagingIncident;
            },
            modelType: Incident,
            props: member([
              row(Permission.ReadProjectIncident, {
                labelIds: [productionLabelId],
                scope: PermissionScope.Labels,
              }),
              row(Permission.EditProjectIncident),
              row(Permission.DeleteProjectIncident),
            ]),
            type: type,
          },
        ).catch((caught: unknown) => {
          return caught;
        });

        expect(error).toBeInstanceOf(NotFoundException);
        expect((error as Error).message).toBe("Incident not found.");
        expect((error as Error).message).not.toContain("Staging label name");
      }
    });

    test("an incident whose labels a block on reading takes away is answered as missing on a write", async () => {
      const stagingIncident: Incident = incidentIn(projectId, [
        labelOf(stagingLabelId, "Staging label name"),
      ]);

      const error: unknown = await AccessControlPermission.checkRecordByModel({
        fetchModelWithAccessControlIds: async (): Promise<Incident> => {
          return stagingIncident;
        },
        modelType: Incident,
        props: member([
          row(Permission.IncidentMember),
          row(Permission.ReadProjectIncident, {
            isBlock: true,
            labelIds: [stagingLabelId],
          }),
        ]),
        type: DatabaseRequestType.Update,
      }).catch((caught: unknown) => {
        return caught;
      });

      expect(error).toBeInstanceOf(NotFoundException);
      expect((error as Error).message).not.toContain("Staging label name");
    });

    test("an incident the caller may read but not edit is refused, saying why", async () => {
      const stagingIncident: Incident = incidentIn(projectId, [
        labelOf(stagingLabelId, "Staging label name"),
      ]);

      const error: unknown = await AccessControlPermission.checkRecordByModel({
        fetchModelWithAccessControlIds: async (): Promise<Incident> => {
          return stagingIncident;
        },
        modelType: Incident,
        props: member([
          row(Permission.ReadProjectIncident),
          row(Permission.EditProjectIncident, {
            labelIds: [productionLabelId],
            scope: PermissionScope.Labels,
          }),
        ]),
        type: DatabaseRequestType.Update,
      }).catch((caught: unknown) => {
        return caught;
      });

      expect(error).toBeInstanceOf(NotAuthorizedException);
      expect((error as Error).message).toContain(
        "You do not have permission to update this Incident.",
      );
    });

    test("an incident the caller may read and edit passes, read once", async () => {
      let reads: number = 0;

      await AccessControlPermission.checkRecordByModel({
        fetchModelWithAccessControlIds: async (): Promise<Incident> => {
          reads++;
          return incidentIn(projectId, [
            labelOf(productionLabelId, "Production label name"),
          ]);
        },
        modelType: Incident,
        props: member([
          row(Permission.ReadProjectIncident, {
            labelIds: [productionLabelId],
            scope: PermissionScope.Labels,
          }),
          row(Permission.EditProjectIncident, {
            labelIds: [productionLabelId, stagingLabelId],
            scope: PermissionScope.Labels,
          }),
        ]),
        type: DatabaseRequestType.Update,
      });

      expect(reads).toBe(1);
    });

    test("a caller who may read no incident is refused a write by id before the record is read", async () => {
      let reads: number = 0;

      await expect(
        AccessControlPermission.checkRecordByModel({
          fetchModelWithAccessControlIds: async (): Promise<Incident> => {
            reads++;
            return incidentIn(projectId, []);
          },
          modelType: Incident,
          props: member([row(Permission.EditProjectIncident)]),
          type: DatabaseRequestType.Update,
        }),
      ).rejects.toThrow(
        "You do not have permission to update incidents: changing or deleting a record needs permission to read it too.",
      );

      expect(reads).toBe(0);
    });

    test("a note the caller may not read is answered as missing on a write, after one more lookup", async () => {
      const lookups: Array<Query<IncidentInternalNote>> = [];

      const error: unknown = await AccessControlPermission.checkRecordByModel({
        fetchModelWithAccessControlIds:
          async (): Promise<IncidentInternalNote> => {
            return noteIn(projectId);
          },
        isRecordFound: async (
          query: Query<IncidentInternalNote>,
        ): Promise<boolean> => {
          lookups.push(query);
          return false;
        },
        modelType: IncidentInternalNote,
        props: member([
          row(Permission.ReadProjectIncident),
          row(Permission.ReadIncidentInternalNote, {
            labelIds: [productionLabelId],
            scope: PermissionScope.Labels,
          }),
          row(Permission.EditIncidentInternalNote),
        ]),
        type: DatabaseRequestType.Update,
      }).catch((caught: unknown) => {
        return caught;
      });

      expect(error).toBeInstanceOf(NotFoundException);
      expect((error as Error).message).toBe(
        "Incident Internal Note not found.",
      );
      // Every rule at once, then the read's alone to tell why.
      expect(lookups).toHaveLength(2);
    });

    test("a note the caller may read but not change is refused by the write's own rule", async () => {
      const lookups: Array<Query<IncidentInternalNote>> = [];

      const error: unknown = await AccessControlPermission.checkRecordByModel({
        fetchModelWithAccessControlIds:
          async (): Promise<IncidentInternalNote> => {
            return noteIn(projectId);
          },
        isRecordFound: async (
          query: Query<IncidentInternalNote>,
        ): Promise<boolean> => {
          lookups.push(query);
          // Outside the edit's labels.
          return false;
        },
        modelType: IncidentInternalNote,
        props: member([
          row(Permission.ReadProjectIncident),
          row(Permission.ReadIncidentInternalNote),
          row(Permission.EditIncidentInternalNote, {
            labelIds: [productionLabelId],
            scope: PermissionScope.Labels,
          }),
        ]),
        type: DatabaseRequestType.Update,
      }).catch((caught: unknown) => {
        return caught;
      });

      expect(error).toBeInstanceOf(NotAuthorizedException);
      expect((error as Error).message).toBe(
        "You do not have permission to update this Incident Internal Note.",
      );
      /*
       * Every rule at once, then the edit's own grant to say why: the read
       * adds nothing to weigh, so it is not looked up.
       */
      expect(lookups).toHaveLength(2);
    });

    test("a record of the caller's project carrying a blocked label is refused", async () => {
      await expect(
        AccessControlPermission.checkAccessControlBlockPermissionByModel({
          fetchModelWithAccessControlIds: async (): Promise<Incident> => {
            return incidentIn(projectId, [
              labelOf(productionLabelId, "Production"),
            ]);
          },
          modelType: Incident,
          props: member([
            row(Permission.IncidentMember),
            row(Permission.EditProjectIncident, {
              isBlock: true,
              labelIds: [productionLabelId],
            }),
          ]),
          type: DatabaseRequestType.Update,
        }),
      ).rejects.toThrow(NotAuthorizedException);
    });

    test.each([
      [DatabaseRequestType.Update, Permission.EditIncidentInternalNote],
      [DatabaseRequestType.Delete, Permission.DeleteIncidentInternalNote],
    ] as Array<[Operation, Permission]>)(
      "a %s of a note whose incident carries a blocked label is refused",
      async (operation: Operation, permission: Permission) => {
        const note: IncidentInternalNote = noteIn(projectId);
        const asked: Array<Query<IncidentInternalNote>> = [];

        const check: (isFound: boolean) => Promise<void> = (
          isFound: boolean,
        ): Promise<void> => {
          return AccessControlPermission.checkAccessControlBlockPermissionByModel(
            {
              fetchModelWithAccessControlIds:
                async (): Promise<IncidentInternalNote> => {
                  return note;
                },
              isRecordFound: async (
                query: Query<IncidentInternalNote>,
              ): Promise<boolean> => {
                asked.push(query);
                return isFound;
              },
              modelType: IncidentInternalNote,
              props: member([
                row(Permission.IncidentMember),
                row(permission, {
                  isBlock: true,
                  labelIds: [productionLabelId],
                }),
              ]),
              type: operation,
            },
          );
        };

        await expect(check(false)).rejects.toThrow(
          `because ${PermissionHelper.getTitle(permission)} is in your team's permission block list`,
        );
        await expect(check(true)).resolves.toBeUndefined();

        // Asked for this note, under the block of the operation.
        expect(String(asked[0]!._id)).toBe(note.id!.toString());
        expect(valuesOf(asked[0]!.incidentId)).toEqual([
          productionLabelId.toString(),
        ]);
      },
    );

    test("a note is written under grants limited to labels only when its incident carries one", async () => {
      const note: IncidentInternalNote = noteIn(projectId);
      const asked: Array<Query<IncidentInternalNote>> = [];

      const check: (isFound: boolean) => Promise<void> = (
        isFound: boolean,
      ): Promise<void> => {
        return AccessControlPermission.checkAccessControlPermissionByModel({
          fetchModelWithAccessControlIds:
            async (): Promise<IncidentInternalNote> => {
              return note;
            },
          isRecordFound: async (
            query: Query<IncidentInternalNote>,
          ): Promise<boolean> => {
            asked.push(query);
            return isFound;
          },
          modelType: IncidentInternalNote,
          props: member([
            row(Permission.IncidentMember, {
              labelIds: [productionLabelId],
              scope: PermissionScope.Labels,
            }),
          ]),
          type: DatabaseRequestType.Update,
        });
      };

      await expect(check(false)).rejects.toThrow(
        "You do not have permission to update this Incident Internal Note.",
      );
      await expect(check(true)).resolves.toBeUndefined();

      expect(sqlOf(asked[0]!._id, "note._id")).toContain(
        'OR "note"."incidentId" IN (SELECT "IncidentLabel"."incidentId"',
      );
    });

    test("a note under a grant over the project is not looked up again", async () => {
      let lookups: number = 0;

      await AccessControlPermission.checkAccessControlPermissionByModel({
        fetchModelWithAccessControlIds:
          async (): Promise<IncidentInternalNote> => {
            return noteIn(projectId);
          },
        isRecordFound: async (): Promise<boolean> => {
          lookups++;
          return false;
        },
        modelType: IncidentInternalNote,
        props: member([row(Permission.IncidentMember)]),
        type: DatabaseRequestType.Update,
      });

      expect(lookups).toBe(0);
    });

    /*
     * The rule weighs every block row of the operation at once, so the
     * refusal names each of their permissions and says one of them holds.
     */
    test("a refusal under several block rows names each of their permissions", async () => {
      await expect(
        AccessControlPermission.checkAccessControlBlockPermissionByModel({
          fetchModelWithAccessControlIds:
            async (): Promise<IncidentInternalNote> => {
              return noteIn(projectId);
            },
          isRecordFound: async (): Promise<boolean> => {
            return false;
          },
          modelType: IncidentInternalNote,
          props: member([
            row(Permission.IncidentAdmin),
            row(Permission.EditIncidentInternalNote, {
              isBlock: true,
              labelIds: [productionLabelId],
            }),
            row(Permission.IncidentMember, {
              isBlock: true,
              labelIds: [stagingLabelId],
            }),
          ]),
          type: DatabaseRequestType.Update,
        }),
      ).rejects.toThrow(
        "because one of Edit Incident Internal Note, Incident Member is in your team's permission block list",
      );
    });

    test("a note's block check reads nothing when its caller cannot look the note up", async () => {
      let reads: number = 0;

      await AccessControlPermission.checkAccessControlBlockPermissionByModel({
        fetchModelWithAccessControlIds:
          async (): Promise<IncidentInternalNote> => {
            reads++;
            return noteIn(projectId);
          },
        modelType: IncidentInternalNote,
        props: member([
          row(Permission.IncidentMember),
          row(Permission.EditIncidentInternalNote, {
            isBlock: true,
            labelIds: [productionLabelId],
          }),
        ]),
        type: DatabaseRequestType.Update,
      });

      // The query the update runs with applies the rule instead.
      expect(reads).toBe(0);
    });

    test("an update by id reads the note once, for its blocks and its grants", async () => {
      let reads: number = 0;
      let lookups: number = 0;

      await AccessControlPermission.checkRecordByModel({
        fetchModelWithAccessControlIds:
          async (): Promise<IncidentInternalNote> => {
            reads++;
            return noteIn(projectId);
          },
        isRecordFound: async (): Promise<boolean> => {
          lookups++;
          return true;
        },
        modelType: IncidentInternalNote,
        props: member([
          row(Permission.IncidentMember, {
            labelIds: [productionLabelId],
            scope: PermissionScope.Labels,
          }),
          row(Permission.EditIncidentInternalNote, {
            isBlock: true,
            labelIds: [stagingLabelId],
          }),
        ]),
        type: DatabaseRequestType.Update,
      });

      expect(reads).toBe(1);
      // One question to the database for every rule at once.
      expect(lookups).toBe(1);
    });
  });

  describe("the label rule's own reads", () => {
    test("reads the block rows of the operation's permissions only", () => {
      const props: DatabaseCommonInteractionProps = member([
        row(Permission.IncidentMember),
        row(Permission.ReadIncidentInternalNote, {
          isBlock: true,
          labelIds: [productionLabelId],
        }),
        row(Permission.DeleteIncidentInternalNote, {
          isBlock: true,
          labelIds: [stagingLabelId],
        }),
      ]);

      expect(
        ReadPermission.getBlockedLabelIds(
          IncidentInternalNote,
          props,
          DatabaseRequestType.Read,
        ).map(String),
      ).toEqual([productionLabelId.toString()]);
      expect(
        ReadPermission.getBlockedLabelIds(
          IncidentInternalNote,
          props,
          DatabaseRequestType.Delete,
        ).map(String),
      ).toEqual([stagingLabelId.toString()]);
      expect(
        ReadPermission.getBlockedLabelIds(
          IncidentInternalNote,
          props,
          DatabaseRequestType.Update,
        ),
      ).toEqual([]);
    });

    test("reads the labels grants are limited to, and none under a grant over the project", () => {
      expect(
        ReadPermission.getGrantedLabelIds(
          IncidentInternalNote,
          member([
            row(Permission.IncidentMember, {
              labelIds: [productionLabelId],
              scope: PermissionScope.Labels,
            }),
          ]),
          DatabaseRequestType.Update,
        ).map(String),
      ).toEqual([productionLabelId.toString()]);

      expect(
        ReadPermission.getGrantedLabelIds(
          IncidentInternalNote,
          member([
            row(Permission.IncidentMember, {
              labelIds: [productionLabelId],
              scope: PermissionScope.Labels,
            }),
            row(Permission.IncidentViewer),
          ]),
          DatabaseRequestType.Read,
        ),
      ).toEqual([]);

      // An owned-scope grant is weighed by owners, not labels.
      expect(
        ReadPermission.getGrantedLabelIds(
          IncidentInternalNote,
          member([
            row(Permission.IncidentMember, { scope: PermissionScope.Owned }),
          ]),
          DatabaseRequestType.Read,
        ),
      ).toEqual([]);
    });
  });
});
