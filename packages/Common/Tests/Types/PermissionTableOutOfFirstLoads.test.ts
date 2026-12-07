import { describe, expect, test } from "@jest/globals";
import childProcess from "child_process";
import fs from "fs";
import path from "path";
import PermissionScope from "../../Types/Database/AccessControl/PermissionScope";
import Permission, {
  doesPermissionsIntersect,
  isLimitedToLabels,
  isScopeApplicable,
} from "../../Types/Permission";
import { PermissionHelper } from "../../Types/PermissionHelper";

/*
 * #12645: every page loads Types/Permission with the models, whose access
 * control names permissions. PermissionHelper's table - a title, a group
 * and four flags for each of some 1,850 rows - came with it, 12,492 bytes
 * of a status page's first load as brotli, though a status page shows no
 * permission's title: esbuild puts a module in one chunk whole, and the
 * status page's subscribe forms name PermissionHelper through the
 * permission gate, which it loads only when one is opened.
 *
 * So the table is in a module of its own (Types/PermissionHelper); the
 * rules every page reads are functions beside the enum; and the words a
 * refusal is written in, which name permissions by their titles, are in
 * Types/PermissionRefusal, which only the server loads. A status page's
 * first load is held to leave the table out (first-load-budgets.js,
 * leavesOut): its ceiling's 2% would not notice the table coming back.
 */

const COMMON_ROOT: string = path.resolve(__dirname, "..", "..");

// The roles no scope narrows: each reaches the whole project.
const UNSCOPED_ROLES: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.SettingsAdmin,
  Permission.SettingsMember,
  Permission.SettingsViewer,
  Permission.BillingAdmin,
  Permission.BillingMember,
  Permission.BillingViewer,
];

describe("the rules every page reads, without the table", () => {
  test("a permission can be scoped, but for the roles that reach the whole project", () => {
    for (const permission of Object.values(Permission)) {
      expect({ permission, scoped: isScopeApplicable(permission) }).toEqual({
        permission,
        scoped: !UNSCOPED_ROLES.includes(permission),
      });
      // PermissionHelper answers with the function.
      expect(PermissionHelper.isScopeApplicable(permission)).toBe(
        isScopeApplicable(permission),
      );
    }
  });

  test.each([
    // [permission, scope, labels on the row, whether its labels narrow it]
    [Permission.IncidentViewer, undefined, 0, false],
    [Permission.IncidentViewer, undefined, 1, true],
    [Permission.IncidentViewer, PermissionScope.All, 0, false],
    [Permission.IncidentViewer, PermissionScope.All, 1, true],
    [Permission.IncidentViewer, PermissionScope.Labels, 0, false],
    [Permission.IncidentViewer, PermissionScope.Labels, 1, true],
    [Permission.IncidentViewer, PermissionScope.Owned, 0, false],
    [Permission.IncidentViewer, PermissionScope.Owned, 1, false],
    [Permission.ProjectAdmin, undefined, 1, true],
    [Permission.ProjectAdmin, PermissionScope.All, 1, false],
    [Permission.ProjectAdmin, PermissionScope.Labels, 1, true],
    [Permission.ProjectAdmin, PermissionScope.Owned, 1, false],
  ] as Array<[Permission, PermissionScope | undefined, number, boolean]>)(
    "%s at scope %s with %s labels is narrowed by them: %s",
    (
      permission: Permission,
      scope: PermissionScope | undefined,
      labels: number,
      narrowed: boolean,
    ) => {
      const row: {
        permission: Permission;
        scope: PermissionScope | undefined;
        labelIds: Array<string>;
      } = {
        permission: permission,
        scope: scope,
        labelIds: labels > 0 ? ["5f8b9c2a-0000-4000-8000-000000000001"] : [],
      };

      expect(isLimitedToLabels(row)).toBe(narrowed);
      expect(PermissionHelper.isLimitedToLabels(row)).toBe(narrowed);
    },
  );

  test("a row without labels is narrowed by none", () => {
    expect(
      isLimitedToLabels({
        permission: Permission.IncidentViewer,
        labelIds: null,
      }),
    ).toBe(false);
    expect(isLimitedToLabels({ permission: Permission.IncidentViewer })).toBe(
      false,
    );
  });

  test("two lists intersect where they share a permission, and an empty or missing one shares none", () => {
    const read: Array<Permission> = [
      Permission.ProjectOwner,
      Permission.ReadProjectMonitor,
    ];

    expect(
      doesPermissionsIntersect(read, [
        Permission.ReadProjectMonitor,
        Permission.ProjectMember,
      ]),
    ).toBe(true);
    expect(doesPermissionsIntersect(read, [Permission.ProjectMember])).toBe(
      false,
    );
    expect(doesPermissionsIntersect([], read)).toBe(false);
    expect(doesPermissionsIntersect(null, read)).toBe(false);
    expect(doesPermissionsIntersect(read, undefined)).toBe(false);
    expect(
      PermissionHelper.doesPermissionsIntersect(read, [
        Permission.ProjectOwner,
      ]),
    ).toBe(true);
  });
});

describe("Types/Permission, which every page loads", () => {
  const source: string = fs.readFileSync(
    path.join(COMMON_ROOT, "Types", "Permission.ts"),
    "utf8",
  );

  test("holds none of the table's rows, and imports neither the table nor the refusals' words", () => {
    // A row's title, not PermissionProps' `title: string;`.
    expect(source).not.toMatch(/^\s*title:\s*["'`]/m);
    expect(source).not.toMatch(/^\s*isAssignableToTenant:\s*(true|false)/m);
    expect(source).not.toMatch(/\bclass PermissionHelper\b/);
    expect(source).not.toMatch(/from\s+["']\.\/PermissionHelper["']/);
    expect(source).not.toMatch(/from\s+["']\.\/PermissionRefusal["']/);
  });

  test("says where the rows are, for whoever looks for them there", () => {
    expect(source).toContain("is in Types/PermissionHelper.ts");
  });
});

/*
 * What every page's first load reads of the permission code, bundled as a
 * production build bundles it (minified, tree-shaken) - in a process of
 * its own, as esbuild needs Node's own Uint8Array - and whether the table's
 * titles are in it.
 */
describe("the modules every page loads", () => {
  const FIRST_LOAD_MODULES: Record<string, string> = {
    Permission: "Types/Permission",
    ModelPermission: "Types/BaseDatabase/ModelPermission",
    HeldPermissionsUtil: "Types/HeldPermissions",
    LabelAccess: "Types/LabelAccess/LabelAccess",
    PermissionUtil: "UI/Utils/Permission",
    BaseModel: "Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel",
    API: "UI/Utils/API/API",
    ModelAPI: "UI/Utils/ModelAPI/ModelAPI",
  };

  const bundle: (alsoHelper: boolean) => string = (
    alsoHelper: boolean,
  ): string => {
    const exports: Array<string> = Object.entries(FIRST_LOAD_MODULES).map(
      ([name, file]: [string, string]): string => {
        return `export { default as ${name} } from ${JSON.stringify(path.join(COMMON_ROOT, file))};`;
      },
    );

    if (alsoHelper) {
      exports.push(
        `export { PermissionHelper } from ${JSON.stringify(path.join(COMMON_ROOT, "Types", "PermissionHelper"))};`,
      );
    }

    return childProcess.execFileSync(
      process.execPath,
      [
        "-e",
        String.raw`
          const fs = require("fs");
          const os = require("os");
          const path = require("path");
          const esbuild = require("esbuild");
          const root = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-permission-table-"));

          async function run() {
            try {
              const entry = path.join(root, "entry.ts");
              fs.writeFileSync(entry, ${JSON.stringify(exports.join("\n"))});
              const built = await esbuild.build({
                entryPoints: [entry],
                bundle: true,
                format: "esm",
                platform: "browser",
                packages: "external",
                minify: true,
                keepNames: true,
                tsconfig: path.join(process.cwd(), "tsconfig.json"),
                write: false,
                logLevel: "silent",
              });
              process.stdout.write(built.outputFiles[0].text);
            } finally {
              fs.rmSync(root, { recursive: true, force: true });
            }
          }

          run().catch((error) => {
            console.error(error);
            process.exit(1);
          });
        `,
      ],
      { cwd: COMMON_ROOT, encoding: "utf8", maxBuffer: 256 * 1024 * 1024 },
    );
  };

  // The table's titles that are not also a permission's value ("Public" is both).
  const values: Set<string> = new Set<string>(Object.values(Permission));
  const titles: Array<string> = Array.from(
    new Set<string>(
      PermissionHelper.getAllPermissionProps().map(
        (row: { title: string }): string => {
          return row.title;
        },
      ),
    ),
  ).filter((title: string): boolean => {
    return !values.has(title);
  });

  const titlesIn: (script: string) => Array<string> = (
    script: string,
  ): Array<string> => {
    return titles.filter((title: string): boolean => {
      return script.includes(JSON.stringify(title));
    });
  };

  test("carry none of the table's titles", () => {
    expect(titlesIn(bundle(false))).toEqual([]);
  }, 120000);

  test("would carry them, were one to name PermissionHelper", () => {
    // Those written whole; a product level's is put together from its role's name.
    expect(titlesIn(bundle(true)).length).toBeGreaterThan(titles.length * 0.9);
  }, 120000);
});
