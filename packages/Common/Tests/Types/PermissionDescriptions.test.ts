import BadDataException from "../../Types/Exception/BadDataException";
import Permission, {
  PermissionGroup,
  PermissionProps,
} from "../../Types/Permission";
import { PermissionHelper } from "../../Types/PermissionHelper";
import PermissionDescriptions, {
  DescribedPermissionProps,
} from "../../Types/PermissionDescriptions";
import fs from "fs";
import path from "path";

/*
 * #12424: the permission table's descriptions are kept apart from its rows
 * (Types/PermissionDescriptions), and the rows are built once.
 *
 * Every page loads Types/Permission with the models, whose access control
 * names permissions; the descriptions were 128 KB of the script each
 * frontend's first load read, shown only where permissions are listed. And
 * PermissionHelper wrote its ~1,850 rows out again on each call, to answer
 * one title, one "may a team be given this?".
 */

const REPOSITORY: string = path.resolve(__dirname, "..", "..", "..", "..");
/*
 * The enterprise edition's pages are read only where the checkout has them:
 * the Common Test job deletes ee/ before it runs, and the Enterprise Edition
 * Test workflow (test.ee.yaml) runs this with it.
 */
const ENTERPRISE_PRESENT: boolean = fs.existsSync(path.join(REPOSITORY, "ee"));
const DESCRIPTIONS_FILE: string = path.resolve(
  __dirname,
  "..",
  "..",
  "Types",
  "PermissionDescriptions.ts",
);

/*
 * The API reference's Permissions guide is drawn by the server, which reads
 * the groups, the permissions and their descriptions from a file of its own
 * (#16979). A change of a description here is a change there too.
 */
describe("the API reference's Permissions guide describes them in the same words", () => {
  interface ListedGroup {
    group: string;
    permissions: Array<{ permission: string; description: string }>;
  }

  test("every permission a team or an API key can be given, in its group", () => {
    const listed: Array<ListedGroup> = JSON.parse(
      fs.readFileSync(
        path.join(
          REPOSITORY,
          "rust/crates/ou-frontend-host/src/api_reference/permissions.json",
        ),
        "utf8",
      ),
    );
    const given: Array<DescribedPermissionProps> =
      PermissionDescriptions.getTenantPermissionProps();
    const groups: Array<ListedGroup> = Object.values(PermissionGroup).map(
      (group: PermissionGroup): ListedGroup => {
        return {
          group: group,
          permissions: given
            .filter((props: DescribedPermissionProps): boolean => {
              return props.group === group;
            })
            .map((props: DescribedPermissionProps) => {
              return {
                permission: props.permission,
                description: props.description,
              };
            }),
        };
      },
    );

    expect(listed).toEqual(
      groups.filter((group: ListedGroup): boolean => {
        return group.permissions.length > 0;
      }),
    );
  });
});

/*
 * The server names a permission by its title too: in the refusal that says
 * which one is missing, and in the API's description. It reads the titles
 * from its schema files, where a title changed here alone would go on being
 * called what it was (#22161).
 */
describe("the server's schema files give each permission the title it has here", () => {
  test("rust/schema-ir/permission-titles.json lists the same titles", () => {
    const listed: Record<string, string> = JSON.parse(
      fs.readFileSync(
        path.join(REPOSITORY, "rust/schema-ir/permission-titles.json"),
        "utf8",
      ),
    );
    const titles: Record<string, string> = Object.fromEntries(
      PermissionHelper.getAllPermissionProps().map(
        (props: PermissionProps): [string, string] => {
          return [props.permission, props.title];
        },
      ),
    );

    expect(listed).toEqual(titles);
    expect(titles[Permission.CreateRunner]).toBe("Create Runner");
  });
});

describe("every permission's row has its description in PermissionDescriptions", () => {
  test("each row has one, written out", () => {
    const missing: Array<string> = [];

    for (const props of PermissionHelper.getAllPermissionProps()) {
      let description: string = "";

      try {
        description = PermissionDescriptions.getDescription(props.permission);
      } catch {
        missing.push(props.permission);
        continue;
      }

      if (description.trim().length === 0) {
        missing.push(props.permission);
      }
    }

    expect(missing).toEqual([]);
  });

  test("only a row has one: each permission the file describes has a row, and is described once", () => {
    const source: string = fs.readFileSync(DESCRIPTIONS_FILE, "utf8");
    const keys: Array<string> = [
      ...source.matchAll(/^\s*\[Permission\.(\w+)\]:/gm),
    ].map((match: RegExpMatchArray): string => {
      return match[1]!;
    });
    const rows: Set<string> = new Set<string>(
      PermissionHelper.getAllPermissionProps().map(
        (props: PermissionProps): string => {
          return props.permission;
        },
      ),
    );
    const enumValues: Record<string, string> = Permission as unknown as Record<
      string,
      string
    >;

    // The rows the table writes out; the product levels' are built.
    expect(keys.length).toBeGreaterThan(1700);

    expect(
      keys.filter((key: string): boolean => {
        return !enumValues[key] || !rows.has(enumValues[key]!);
      }),
    ).toEqual([]);
    expect(
      keys.filter((key: string, index: number): boolean => {
        return keys.indexOf(key) !== index;
      }),
    ).toEqual([]);
  });

  test("the described rows are the table's rows, in its order, each with its description and nothing else changed", () => {
    const rows: Array<PermissionProps> =
      PermissionHelper.getAllPermissionProps();
    const described: Array<DescribedPermissionProps> =
      PermissionDescriptions.getAllPermissionProps();

    expect(described).toHaveLength(rows.length);

    rows.forEach((props: PermissionProps, index: number) => {
      expect(described[index]).toEqual({
        ...props,
        description: PermissionDescriptions.getDescription(props.permission),
      });
    });
  });

  test("the tenant rows, the roles and the dictionary are the table's, with descriptions", () => {
    const permissionsOf: (
      rows: ReadonlyArray<PermissionProps>,
    ) => Array<Permission> = (
      rows: ReadonlyArray<PermissionProps>,
    ): Array<Permission> => {
      return rows.map((props: PermissionProps): Permission => {
        return props.permission;
      });
    };

    expect(
      permissionsOf(PermissionDescriptions.getTenantPermissionProps()),
    ).toEqual(permissionsOf(PermissionHelper.getTenantPermissionProps()));
    expect(
      permissionsOf(PermissionDescriptions.getRolePermissionProps()),
    ).toEqual(permissionsOf(PermissionHelper.getRolePermissionProps()));

    const dictionary: Record<string, DescribedPermissionProps> =
      PermissionDescriptions.getAllPermissionPropsAsDictionary() as Record<
        string,
        DescribedPermissionProps
      >;

    expect(Object.keys(dictionary)).toEqual(
      Object.keys(PermissionHelper.getAllPermissionPropsAsDictionary()),
    );
    expect(dictionary[Permission.ProjectOwner]!.description).toBe(
      PermissionDescriptions.getDescription(Permission.ProjectOwner),
    );
  });

  test("a product level's description is built from its product, as its title is", () => {
    expect(PermissionHelper.getTitle(Permission.CloudAdmin)).toBe(
      "Cloud Admin",
    );
    expect(PermissionDescriptions.getDescription(Permission.CloudViewer)).toBe(
      "Reads Cloud's records as Viewer reads them, and changes nothing. Nothing outside it: no other product, and none of the project's settings, teams, members, API keys, SSO or billing.",
    );
    expect(
      PermissionDescriptions.getDescription(Permission.InventoryAdmin),
    ).toMatch(/^Does everything Inventory Viewer does, /);
  });

  test("a permission without a row has no description, refused as its title is", () => {
    // OneUptime grants AuthenticatedRequest itself: it has no row by design.
    expect(() => {
      return PermissionHelper.getTitle(Permission.AuthenticatedRequest);
    }).toThrow(
      new BadDataException(
        "AuthenticatedRequest does not have permission props",
      ),
    );
    expect(() => {
      return PermissionDescriptions.getDescription(
        Permission.AuthenticatedRequest,
      );
    }).toThrow(
      new BadDataException(
        "AuthenticatedRequest does not have permission props",
      ),
    );

    // Nor does a name the object prototype has.
    expect(() => {
      return PermissionDescriptions.getDescription("constructor" as Permission);
    }).toThrow(BadDataException);
    expect(() => {
      return PermissionHelper.getTitle("toString" as Permission);
    }).toThrow(BadDataException);
  });
});

describe("PermissionHelper builds its table once", () => {
  type Builder = { buildAllPermissionProps: () => Array<PermissionProps> };

  test("however many lookups follow, the rows are written out once", () => {
    jest.isolateModules(() => {
      const fresh: typeof PermissionHelper = (
        jest.requireActual("../../Types/PermissionHelper") as {
          PermissionHelper: typeof PermissionHelper;
        }
      ).PermissionHelper;
      const build: jest.SpyInstance = jest.spyOn(
        fresh as unknown as Builder,
        "buildAllPermissionProps",
      );

      try {
        for (let call: number = 0; call < 10000; call++) {
          fresh.getTitle(Permission.ProjectAdmin);
          fresh.isAssignableToTenant(Permission.IncidentMember);
          fresh.isAccessControlPermission(Permission.ReadDashboard);
        }

        fresh.getPermissionTitles([Permission.ProjectOwner]);
        fresh.getTenantPermissionValues();
        fresh.getTenantPermissionProps();
        fresh.getRolePermissionProps();
        fresh.getAccessControlPermissionProps();
        fresh.getPermissionsByGroup(fresh.getAllPermissionProps()[0]!.group);
        fresh.getAllPermissionPropsAsDictionary();

        expect(build).toHaveBeenCalledTimes(1);
      } finally {
        build.mockRestore();
      }
    });
  });

  test("its rows are shared, but each list is the caller's own to sort or filter", () => {
    const first: Array<PermissionProps> =
      PermissionHelper.getAllPermissionProps();
    const second: Array<PermissionProps> =
      PermissionHelper.getAllPermissionProps();

    expect(second).not.toBe(first);
    expect(second[0]).toBe(first[0]);

    const length: number = first.length;
    first.reverse();
    first.pop();

    expect(PermissionHelper.getAllPermissionProps()).toHaveLength(length);
    expect(PermissionHelper.getAllPermissionProps()[0]).toBe(second[0]);

    const tenant: Array<PermissionProps> =
      PermissionHelper.getTenantPermissionProps();
    tenant.length = 0;
    expect(PermissionHelper.getTenantPermissionProps().length).toBeGreaterThan(
      0,
    );

    const values: Set<string> = PermissionHelper.getTenantPermissionValues();
    values.delete(Permission.ProjectAdmin);
    expect(PermissionHelper.isAssignableToTenant(Permission.ProjectAdmin)).toBe(
      true,
    );

    const described: Array<DescribedPermissionProps> =
      PermissionDescriptions.getRolePermissionProps();
    described.length = 0;
    expect(
      PermissionDescriptions.getRolePermissionProps().length,
    ).toBeGreaterThan(0);
  });

  test("an access control permission is told from its row, a tenant one from the tenant rows", () => {
    const rows: Array<PermissionProps> =
      PermissionHelper.getAllPermissionProps();

    for (const props of rows) {
      expect(PermissionHelper.isAccessControlPermission(props.permission)).toBe(
        props.isAccessControlPermission,
      );
      expect(PermissionHelper.isAssignableToTenant(props.permission)).toBe(
        props.isAssignableToTenant,
      );
    }

    expect(PermissionHelper.isAssignableToTenant(42)).toBe(false);
    expect(PermissionHelper.isAssignableToTenant("NotAPermission")).toBe(false);
    expect(
      PermissionHelper.isAccessControlPermission(
        Permission.AuthenticatedRequest,
      ),
    ).toBe(false);
  });
});

describe("the descriptions load only where one is shown", () => {
  /*
   * Types/Permission loads with every page; importing the descriptions from
   * it, or from anything a page loads first, would put them back in every
   * first load. These are the files that show a description, each on a page
   * of its own or on the server. Before adding one, check the page it is on
   * loads it lazily (Common/Scripts/first-load-budgets.js).
   */
  const SHOWN_BY: Array<string> = [
    "packages/App/FeatureSet/Dashboard/src/Components/CustomRole/BuiltInRolesCard.tsx",
    "packages/App/FeatureSet/Dashboard/src/Components/Permission/RoleCardSelectOptions.ts",
    "packages/App/FeatureSet/Dashboard/src/Components/Permission/RolePickerOptions.ts",
    "packages/App/FeatureSet/Docs/Utils/PermissionsTable.ts",
    "packages/Common/UI/Components/Forms/Fields/PermissionPicker.tsx",
  ];

  const SOURCE_FILE: RegExp = new RegExp("\\.tsx?$");
  const IMPORTS_DESCRIPTIONS: RegExp = new RegExp(
    "from\\s+[\"'][^\"']*Types/PermissionDescriptions[\"']",
  );

  const importersOf: (directory: string) => Array<string> = (
    directory: string,
  ): Array<string> => {
    const found: Array<string> = [];

    const read: (current: string) => void = (current: string): void => {
      for (const entry of fs.readdirSync(current, { withFileTypes: true })) {
        if (
          entry.name === "node_modules" ||
          entry.name === "Tests" ||
          entry.name === "build" ||
          entry.name === "dist" ||
          entry.name.startsWith(".")
        ) {
          continue;
        }

        const full: string = path.join(current, entry.name);

        if (entry.isDirectory()) {
          read(full);
        } else if (
          SOURCE_FILE.test(entry.name) &&
          IMPORTS_DESCRIPTIONS.test(fs.readFileSync(full, "utf8"))
        ) {
          found.push(path.relative(REPOSITORY, full).split(path.sep).join("/"));
        }
      }
    };

    read(directory);

    return found;
  };

  /*
   * Nor does the table: since #12645 its rows are in Types/PermissionHelper,
   * which the dashboards' permission gate loads on their first load.
   */
  test.each(["Permission.ts", "PermissionHelper.ts"])(
    "Types/%s does not import them",
    (file: string) => {
      const source: string = fs.readFileSync(
        path.resolve(__dirname, "..", "..", "Types", file),
        "utf8",
      );

      expect(source).not.toMatch(/PermissionDescriptions["']/);
      expect(source).not.toMatch(/^\s*description:/m);
    },
  );

  test("only the files that show one do", () => {
    const importers: Array<string> = [
      ...importersOf(path.join(REPOSITORY, "packages", "Common")),
      ...importersOf(path.join(REPOSITORY, "packages", "App")),
      // The enterprise edition's pages are built into the dashboards.
      ...(ENTERPRISE_PRESENT ? importersOf(path.join(REPOSITORY, "ee")) : []),
    ].sort();

    expect(importers).toEqual([...SHOWN_BY].sort());
  });
});
