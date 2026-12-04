import CreatePermission, {
  CreateParent,
} from "../../../Server/Types/Database/Permissions/CreatePermission";
import ModelPermission from "../../../Server/Types/Database/Permissions/Index";
import OwnedScopePermission from "../../../Server/Types/Database/Permissions/OwnedScopePermission";
import { UnreadableParentException } from "../../../Server/Utils/Database/ProjectScopedReferenceValidator";
import AllModelTypes from "../../../Models/DatabaseModels/Index";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import { ColumnAccessControl } from "../../../Types/BaseDatabase/AccessControl";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import PermissionScope from "../../../Types/Database/AccessControl/PermissionScope";
import Dictionary from "../../../Types/Dictionary";
import ObjectID from "../../../Types/ObjectID";
import Permission, {
  PermissionProps,
  UserPermission,
} from "../../../Types/Permission";
import { PermissionHelper } from "../../../Types/PermissionHelper";
import UserType from "../../../Types/UserType";
import { ON_HIGHEST_PLAN } from "../TestingUtils/RequestPlan";
import { describe, expect, jest, test } from "@jest/globals";
import fs from "fs";
import path from "path";

// Every refusal below is deliberate; @CaptureSpan logs each one's stack.
jest.mock("../../../Server/Utils/Logger");

/*
 * A RECORD'S PARENTS FOLLOW THE CALLER'S READ ON EVERY WRITE.
 *
 *   - Every model whose parent an update may change - the column
 *     permissions of its parent relation or of its ID column name someone -
 *     is pinned here, and swept through the update's parent check
 *     (UpdatePermission.checkParentPermission), which DatabaseService asks
 *     of every update before its hooks, and after them should a hook name
 *     another parent. A new one fails this test until it is weighed.
 *   - Only ProjectReferencesService says its own hooks hold a write's
 *     references to the project; every other service has the parents and
 *     the listed records it is given looked up in the project
 *     (DatabaseService.checksReferencesInProject).
 *   - A create permission limited to owned records makes only records its
 *     creator will own: every model whose records have owners of their own
 *     gives its creator an owner row (DatabaseService.autoOwnerOnCreate),
 *     whatever kind of resource it is.
 */

type ModelType = { new (): BaseModel };

const PROJECT_ID: ObjectID = new ObjectID(
  "0193c0de-abab-4aaa-8bbb-000000000001",
);
const LABEL_ID: ObjectID = new ObjectID("0193c0de-abab-4aaa-8bbb-0000000000a1");
const HELD_PARENT: string = "0193c0de-abab-4aaa-8bbb-00000000f001";
const NEW_PARENT: string = "0193c0de-abab-4aaa-8bbb-00000000f002";

// The models whose parent an update may change, as their tables are named.
const PARENTS_AN_UPDATE_MAY_CHANGE: Array<string> = [
  "MetricPipelineRule",
  "StatusPageAnnouncement",
  "StatusPageAnnouncementTemplate",
];

const BUILT_IN_ROLES: Set<string> = new Set<string>(
  PermissionHelper.getRolePermissionProps().map(
    (props: PermissionProps): string => {
      return props.permission.toString();
    },
  ),
);

const SERVER_DIRECTORY: string = path.resolve(__dirname, "../../../Server");
const EE_SERVER_DIRECTORY: string = path.resolve(
  __dirname,
  "../../../../../ee/Server",
);

function listTypeScriptFiles(directory: string): Array<string> {
  const found: Array<string> = [];

  if (!fs.existsSync(directory)) {
    return found;
  }

  for (const entry of fs.readdirSync(directory, { withFileTypes: true })) {
    const full: string = path.join(directory, entry.name);

    if (entry.isDirectory()) {
      if (entry.name === "node_modules" || entry.name === "build") {
        continue;
      }

      found.push(...listTypeScriptFiles(full));
    } else if (entry.name.endsWith(".ts")) {
      found.push(full);
    }
  }

  return found;
}

const modelsWhoseParentAnUpdateMayChange: () => Array<ModelType> =
  (): Array<ModelType> => {
    return (AllModelTypes as Array<ModelType>).filter(
      (modelType: ModelType): boolean => {
        const model: BaseModel = new modelType();
        const parent: CreateParent | null =
          CreatePermission.getCreateParent(modelType);

        if (!parent) {
          return false;
        }

        const accessControl: Dictionary<ColumnAccessControl> =
          model.getColumnAccessControlForAllColumns();

        return (
          (accessControl[parent.relation]?.update || []).length > 0 ||
          Boolean(
            parent.idColumn &&
              (accessControl[parent.idColumn]?.update || []).length > 0,
          )
        );
      },
    );
  };

// A permission of the model's update list that reads nothing of the parent.
const updateGrantOf: (modelType: ModelType) => Permission = (
  modelType: ModelType,
): Permission => {
  return (new modelType().updateRecordPermissions || []).find(
    (permission: Permission): boolean => {
      return !BUILT_IN_ROLES.has(permission.toString());
    },
  )!;
};

const readGrantOf: (modelType: ModelType) => Permission = (
  modelType: ModelType,
): Permission => {
  return (new modelType().readRecordPermissions || []).find(
    (permission: Permission): boolean => {
      return !BUILT_IN_ROLES.has(permission.toString());
    },
  )!;
};

const row: (
  permission: Permission,
  labelIds?: Array<ObjectID>,
) => UserPermission = (
  permission: Permission,
  labelIds: Array<ObjectID> = [],
): UserPermission => {
  return {
    _type: "UserPermission",
    permission: permission,
    labelIds: labelIds,
    isBlockPermission: false,
    scope: labelIds.length > 0 ? PermissionScope.Labels : PermissionScope.All,
  };
};

const memberWith: (
  rows: Array<UserPermission>,
) => DatabaseCommonInteractionProps = (
  rows: Array<UserPermission>,
): DatabaseCommonInteractionProps => {
  return {
    userId: ObjectID.generate(),
    userType: UserType.User,
    tenantId: PROJECT_ID,
    ...ON_HIGHEST_PLAN,
    userGlobalAccessPermission: {
      _type: "UserGlobalAccessPermission",
      projectIds: [PROJECT_ID],
      globalPermissions: [Permission.Public, Permission.User],
    },
    userTenantAccessPermission: {
      [PROJECT_ID.toString()]: {
        _type: "UserTenantAccessPermission",
        projectId: PROJECT_ID,
        permissions: rows,
      },
    },
  };
};

// The update's data naming `ids` as the parent.
const naming: (parent: CreateParent, ids: Array<string>) => unknown = (
  parent: CreateParent,
  ids: Array<string>,
): unknown => {
  if (parent.isList) {
    return {
      [parent.relation]: ids.map((id: string): Record<string, string> => {
        return { _id: id };
      }),
    };
  }

  return { [parent.idColumn || parent.relation]: new ObjectID(ids[0]!) };
};

describe("every model whose parent an update may change", () => {
  test("is one of the pinned models", () => {
    expect(
      modelsWhoseParentAnUpdateMayChange()
        .map((modelType: ModelType): string => {
          return new modelType().tableName || "";
        })
        .sort(),
    ).toEqual([...PARENTS_AN_UPDATE_MAY_CHANGE].sort());
  });

  test.each(
    modelsWhoseParentAnUpdateMayChange().map(
      (modelType: ModelType): [string, ModelType] => {
        return [new modelType().tableName || "", modelType];
      },
    ),
  )(
    "%s moves only to a parent its editor may read; the one it has is not asked again",
    async (_name: string, modelType: ModelType) => {
      const parent: CreateParent = CreatePermission.getCreateParent(modelType)!;
      const lookups: Array<Array<string>> = [];

      const props: DatabaseCommonInteractionProps = memberWith([
        row(updateGrantOf(modelType)),
        row(readGrantOf(modelType)),
        row(readGrantOf(parent.parentModelType), [LABEL_ID]),
      ]);

      const check: (ids: Array<string>) => Promise<Array<string>> = async (
        ids: Array<string>,
      ): Promise<Array<string>> => {
        return await ModelPermission.checkUpdateParentPermission({
          modelType: modelType,
          data: naming(parent, ids),
          props: props,
          heldParentIds: [[HELD_PARENT]],
          referencesCheckedInProject: true,
          findReadableParentIds: async (lookup: {
            ids: Array<string>;
          }): Promise<Array<string>> => {
            lookups.push(lookup.ids);
            return lookup.ids.filter((id: string): boolean => {
              return id === HELD_PARENT;
            });
          },
          findParentIdsInProject: async (): Promise<Array<string>> => {
            return [];
          },
        });
      };

      await expect(check([HELD_PARENT])).resolves.toEqual([HELD_PARENT]);
      expect(lookups).toEqual([]);

      await expect(check([NEW_PARENT])).rejects.toBeInstanceOf(
        UnreadableParentException,
      );
      expect(lookups).toEqual([[NEW_PARENT]]);
    },
  );
});

describe("the shared update path asks it, once, around the hooks", () => {
  const source: string = fs.readFileSync(
    path.join(SERVER_DIRECTORY, "Services/DatabaseService.ts"),
    "utf8",
  );

  /*
   * The whole of _updateBy, up to the class's next member: a fixed number
   * of its first characters stopped short of the permission check once
   * the method grew (#10957 added the unique name's hold), and read as if
   * the check were gone.
   */
  const UPDATE_BY: string =
    "private async _updateBy(updateBy: UpdateBy<TBaseModel>): Promise<number> {";
  const NEXT_MEMBER: RegExp = /\n {2}(?:public|private|protected)\b/;

  function readUpdateBy(): string {
    const start: number = source.indexOf(UPDATE_BY);

    expect(start).toBeGreaterThan(-1);

    const next: RegExpExecArray | null = NEXT_MEMBER.exec(
      source.slice(start + UPDATE_BY.length),
    );

    expect(next).not.toBeNull();

    return source.slice(start, start + UPDATE_BY.length + next!.index);
  }

  test("reads the update path to its end, and no further", () => {
    const update: string = readUpdateBy();
    const closing: number = update.lastIndexOf("\n  }\n");

    // The row's write, far past where the window used to end, is in it.
    expect(update.indexOf("await this.getRepository().save(savedItem);")).toBe(
      update.lastIndexOf("await this.getRepository().save(savedItem);"),
    );
    expect(update).toContain("await this.getRepository().save(savedItem);");

    // It ends at the method's closing brace: after it, only the next member's comment.
    expect(closing).toBeGreaterThan(-1);
    expect(update.slice(closing + "\n  }\n".length).trim()).toMatch(
      /^(?:\/\*[\s\S]*\*\/|\/\/[^\n]*)?$/,
    );
  });

  test("before the update's hooks, and after them for parents a hook names", () => {
    const update: string = readUpdateBy();
    const calls: Array<string> = [
      "await this.checkUpdateNamedRecords(",
      "await this.onBeforeUpdate(updateBy)",
      "await this.checkUpdateParentsAfterHooks(",
      "await ModelPermission.checkUpdateQueryPermissions(",
    ];

    // Each is asked once on the path, so its place below is the only one.
    for (const call of calls) {
      expect([call, update.split(call).length - 1]).toEqual([call, 1]);
    }

    const [before, hooks, after, permission] = calls.map(
      (call: string): number => {
        return update.indexOf(call);
      },
    ) as [number, number, number, number];

    expect(before).toBeGreaterThan(-1);
    expect(hooks).toBeGreaterThan(before);
    expect(after).toBeGreaterThan(hooks);
    expect(permission).toBeGreaterThan(after);
  });

  test("no service checks a parent change of its own instead", () => {
    const offenders: Array<string> = [];

    for (const file of [
      ...listTypeScriptFiles(path.join(SERVER_DIRECTORY, "Services")),
      ...listTypeScriptFiles(path.join(EE_SERVER_DIRECTORY, "Services")),
    ]) {
      const text: string = fs.readFileSync(file, "utf8");

      if (
        text.includes("checkUpdateParentPermission") &&
        !file.endsWith("DatabaseService.ts")
      ) {
        offenders.push(path.relative(SERVER_DIRECTORY, file));
      }
    }

    expect(offenders).toEqual([]);
  });
});

describe("which services check the references a write names themselves", () => {
  test("only ProjectReferencesService says so; every other service has them looked up", () => {
    const overriding: Array<string> = [];

    for (const file of [
      ...listTypeScriptFiles(SERVER_DIRECTORY),
      ...listTypeScriptFiles(EE_SERVER_DIRECTORY),
    ]) {
      const text: string = fs.readFileSync(file, "utf8");

      if (text.includes("checksReferencesInProject(): boolean")) {
        overriding.push(path.basename(file));
      }
    }

    expect(overriding.sort()).toEqual([
      "DatabaseService.ts",
      "ProjectReferencesService.ts",
    ]);
  });
});

describe("a create limited to owned records makes a record its creator owns", () => {
  test("every operational resource has owner rows of its own", () => {
    const withoutOwners: Array<string> = (AllModelTypes as Array<ModelType>)
      .filter((modelType: ModelType): boolean => {
        return Boolean(new modelType().isOperationalResource);
      })
      .filter((modelType: ModelType): boolean => {
        return !OwnedScopePermission.hasOwnerTables(modelType);
      })
      .map((modelType: ModelType): string => {
        return modelType.name;
      });

    expect(withoutOwners).toEqual([]);
  });

  test("the creator of an operational resource becomes an owner, and of any other record with owner rows when their create relies on it", () => {
    const source: string = fs.readFileSync(
      path.join(SERVER_DIRECTORY, "Services/DatabaseService.ts"),
      "utf8",
    );
    const start: number = source.indexOf("private async autoOwnerOnCreate(");
    const body: string = source.slice(start, source.indexOf("\n  }\n", start));

    expect(start).toBeGreaterThan(-1);
    expect(body).toContain(
      "if (!isOperationalResource && !this.createReliesOnOwnership(props)) {",
    );
    expect(body).toContain(
      "await this.insertCreatorAsOwner(createdItem, props);",
    );

    // The owner row names the creator, in the record's own owner table.
    const rowStart: number = source.indexOf("private getCreatorOwnerRow(");
    const row: string = source.slice(
      rowStart,
      source.indexOf("\n  }\n", rowStart),
    );

    expect(rowStart).toBeGreaterThan(-1);
    expect(row).toContain("ownerTableRegistry.get(modelName)");

    // The hosts, clusters and the rest carry owners, but are no operational resource.
    expect(
      (AllModelTypes as Array<ModelType>).filter(
        (modelType: ModelType): boolean => {
          return (
            OwnedScopePermission.hasOwnerTables(modelType) &&
            !new modelType().isOperationalResource
          );
        },
      ).length,
    ).toBeGreaterThan(10);
  });

  /*
   * A creator whose permission to create reaches only what they own is made
   * its owner right after the save - before the record's list place, its
   * images, its hooks and the best-effort owner row of everyone else - and a
   * record they could not be made the owner of is deleted again, the create
   * refused.
   */
  test("a creator who relies on owning what they create owns it before anything else happens to it, or it is undone", () => {
    const source: string = fs.readFileSync(
      path.join(SERVER_DIRECTORY, "Services/DatabaseService.ts"),
      "utf8",
    );

    // A create runs in _create, which create hands it to.
    const entryStart: number = source.indexOf(
      "public async create(createBy: CreateBy<TBaseModel>): Promise<TBaseModel> {",
    );
    const entry: string = source.slice(
      entryStart,
      source.indexOf("\n  }\n", entryStart),
    );

    expect(entryStart).toBeGreaterThan(-1);
    expect(entry).toContain("return await this._create(createBy, handedBack);");

    /*
     * The whole of _create, to its closing brace: its steps are read
     * wherever they fall in it, however long it grows.
     */
    const start: number = source.indexOf(
      "private async _create(\n    createBy: CreateBy<TBaseModel>,",
    );
    const create: string = source.slice(
      start,
      source.indexOf("\n  }\n", start),
    );

    const decided: number = create.indexOf(
      "this.createReliesOnOwnership(createBy.props) &&\n      OwnedScopePermission.hasOwnerTables(this.modelType);",
    );
    const saved: number = create.indexOf(
      "await this.getRepository().save(createBy.data);",
    );
    const owned: number = create.indexOf(
      "await this.makeCreatorOwnerOrUndo(createBy.data, createBy.props);",
    );
    const listPlace: number = create.indexOf(
      "await this.applyListOrderCreatePlan(listOrderPlan);",
    );
    const hooks: number = create.indexOf("await this.onCreateSuccess(");
    const bestEffort: number = create.indexOf(
      "if (!createBy.props.ignoreHooks && !isOwnedByCreatorFirst) {",
    );

    expect(start).toBeGreaterThan(-1);
    expect(decided).toBeGreaterThan(-1);
    expect(saved).toBeGreaterThan(decided);
    expect(owned).toBeGreaterThan(saved);
    expect(listPlace).toBeGreaterThan(owned);
    expect(hooks).toBeGreaterThan(owned);
    expect(bestEffort).toBeGreaterThan(hooks);

    const helperStart: number = source.indexOf(
      "private async makeCreatorOwnerOrUndo(",
    );
    const helper: string = source.slice(
      helperStart,
      source.indexOf("\n  }\n", helperStart),
    );

    expect(helper).toContain("await this.isCreatorOwnerOf(createdItem, props)");
    expect(helper).toContain("await this.hardDeleteBy({");
    expect(helper).toContain("ignoreHooks: true,");
    expect(helper).toContain("throw new ServerException(");
  });

  test("a model that takes its owners from a parent is created only on a parent its creator owns", () => {
    const source: string = fs.readFileSync(
      path.join(
        SERVER_DIRECTORY,
        "Types/Database/Permissions/CreateScopePermission.ts",
      ),
      "utf8",
    );

    expect(source).toContain("OwnedScopePermission.hasOwnerTables(modelType)");
    expect(source).toContain("ownedThrough.fkColumn");
    expect(source).toContain("OwnedScopePermission.getOwnedIds(");
  });
});

/*
 * The owners picked in a create form go on the record once it is saved, and
 * a refusal then would drop them: every service that adds them for their
 * creator (addOwners' onCreatorsBehalf) asks whether the creator may add
 * them first, from its create hook (OwnerRuleAssignment
 * .checkOwnersPickedOnCreate), so a pick that is refused refuses the create.
 */

// A service's create hook, from its signature to its closing brace.
function createHookOf(text: string): string {
  const start: number = text.indexOf(
    "protected override async onBeforeCreate(",
  );

  if (start < 0) {
    return "";
  }

  const end: number = text.indexOf("\n  }\n", start);

  return end > start ? text.slice(start, end) : "";
}

describe("owners picked on create are asked about before the record is saved", () => {
  test("every service that adds them for their creator asks first, from its create hook", () => {
    const missing: Array<string> = [];
    let services: number = 0;

    for (const file of listTypeScriptFiles(
      path.join(SERVER_DIRECTORY, "Services"),
    )) {
      const text: string = fs.readFileSync(file, "utf8");

      if (!text.includes("onCreatorsBehalf: boolean = false")) {
        continue;
      }

      services++;

      if (
        !createHookOf(text).includes(
          "OwnerRuleAssignment.checkOwnersPickedOnCreate({",
        )
      ) {
        missing.push(path.basename(file));
      }
    }

    expect(services).toBe(7);
    expect(missing).toEqual([]);
  });

  test("every service that adds them for their creator hands that on to OwnerRuleAssignment.addOwners", () => {
    const missing: Array<string> = [];

    for (const file of listTypeScriptFiles(
      path.join(SERVER_DIRECTORY, "Services"),
    )) {
      const text: string = fs.readFileSync(file, "utf8");

      if (
        text.includes("onCreatorsBehalf: boolean = false") &&
        !text.includes("onCreatorsBehalf: onCreatorsBehalf,")
      ) {
        missing.push(path.basename(file));
      }
    }

    expect(missing).toEqual([]);
  });

  /*
   * An incident declared from a template takes the template's labels, and
   * its owners, in the same hook: the declarer's own picks are asked about
   * on the incident as it will be saved - after the template is applied,
   * before its number is taken - and the template's owners, which are the
   * template's to name, are not asked about as the declarer's.
   */
  test("an incident's are asked about as the declarer picked them, once its template is applied", () => {
    const hook: string = createHookOf(
      fs.readFileSync(
        path.join(SERVER_DIRECTORY, "Services/IncidentService.ts"),
        "utf8",
      ),
    );

    const picked: number = hook.indexOf("OwnerRuleAssignment.getOwnersPicked(");
    const handedOver: number = hook.indexOf(
      "await this.handOverTemplateOwners({",
    );
    const templateLabels: number = hook.indexOf(
      "createBy.data.labels = stubs;",
    );
    const asked: number = hook.indexOf(
      "OwnerRuleAssignment.checkOwnersPickedOnCreate({",
    );
    const numbered: number = hook.indexOf("this.takeNextIncidentNumber(");

    expect(picked).toBeGreaterThan(-1);
    expect(handedOver).toBeGreaterThan(picked);
    expect(templateLabels).toBeGreaterThan(picked);
    expect(asked).toBeGreaterThan(handedOver);
    expect(asked).toBeGreaterThan(templateLabels);
    expect(numbered).toBeGreaterThan(asked);
    expect(hook.slice(asked, asked + 600)).toContain(
      "miscDataProps: ownersPicked,",
    );
  });
});
