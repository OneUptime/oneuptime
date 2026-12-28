import {
  WHOLE_PROJECT_ROLES,
  ROLE_AREAS,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Permission/RoleCatalog";
import {
  getUnifiedApplicableScopes,
  getUnifiedProductAccessEntries,
  getUnifiedProductByKey,
  getUnifiedProductLevelOfPermission,
  isUnifiedNoChange,
  planUnifiedProductAccessChange,
  ProductAccessRow,
  STARTER_TEAM_PRESETS,
  UNIFIED_PRODUCT_ACCESS_PERMISSION_VALUES,
  UNIFIED_PRODUCTS,
  UnifiedProductAccessChange,
  UnifiedProductAccessEntry,
  UnifiedProductDefinition,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Permission/UnifiedProductAccess";
import PermissionScope from "../../../Types/Database/AccessControl/PermissionScope";
import Permission from "../../../Types/Permission";
import { PermissionHelper } from "../../../Types/PermissionHelper";
import ProductKey from "../../../Types/Product/ProductKey";
import {
  PRODUCT_LEVEL_PERMISSION_VALUES,
  PRODUCTS_WITH_LEVELS,
  ProductLevel,
} from "../../../Types/Product/ProductLevels";
import { describe, expect, test } from "@jest/globals";

const LABEL_PROD: string = "11685000-0000-4000-8000-000000000001";
const LABEL_EU: string = "11685000-0000-4000-8000-000000000002";

describe("UnifiedProductAccess catalog and planner", () => {
  test("unifies all 12 legacy areas and 27 ProductLevels products into 39 rows covering all 114 product/area roles (118 built-in roles total)", () => {
    expect(UNIFIED_PRODUCTS).toHaveLength(
      ROLE_AREAS.length + PRODUCTS_WITH_LEVELS.length,
    );
    expect(UNIFIED_PRODUCTS).toHaveLength(39);

    expect(UNIFIED_PRODUCT_ACCESS_PERMISSION_VALUES).toHaveLength(
      ROLE_AREAS.length * 3 + PRODUCT_LEVEL_PERMISSION_VALUES.length,
    );
    expect(UNIFIED_PRODUCT_ACCESS_PERMISSION_VALUES).toHaveLength(114);

    // Together with the 4 whole-project roles, every single built-in role is accounted for.
    const allBuiltInRoles: Set<Permission> = new Set<Permission>([
      ...WHOLE_PROJECT_ROLES.map((role: { permission: Permission }) => {
        return role.permission;
      }),
      ...UNIFIED_PRODUCT_ACCESS_PERMISSION_VALUES,
    ]);

    expect(allBuiltInRoles.size).toBe(118);

    for (const perm of PermissionHelper.getRolePermissionProps()) {
      expect(allBuiltInRoles.has(perm.permission)).toBe(true);
    }

    for (const perm of PRODUCT_LEVEL_PERMISSION_VALUES) {
      expect(allBuiltInRoles.has(perm)).toBe(true);
    }
  });

  test("honest level descriptions reflect real Member vs Admin semantics on legacy areas", () => {
    const statusPages: UnifiedProductDefinition = getUnifiedProductByKey(
      ProductKey.StatusPages,
    )!;
    expect(statusPages.levelDescriptions[ProductLevel.Member]).toBe(
      statusPages.levelDescriptions[ProductLevel.Admin],
    );

    const workflows: UnifiedProductDefinition = getUnifiedProductByKey(
      ProductKey.Workflows,
    )!;
    expect(workflows.levelDescriptions[ProductLevel.Member]).toContain(
      "not change",
    );
    expect(workflows.levelDescriptions[ProductLevel.Admin]).toContain("Build");

    const cloud: UnifiedProductDefinition = getUnifiedProductByKey(
      ProductKey.Cloud,
    )!;
    expect(cloud.levelDescriptions[ProductLevel.Member]).toContain("records");
    expect(cloud.levelDescriptions[ProductLevel.Admin]).toContain("settings");
  });

  test("applicable scopes honor PermissionScopeNarrowing and API key non-ownership", () => {
    expect(
      getUnifiedApplicableScopes({
        permission: Permission.IncidentMember,
        supportsOwnedScope: true,
      }),
    ).toEqual([
      PermissionScope.All,
      PermissionScope.Owned,
      PermissionScope.Labels,
    ]);

    // API keys own nothing: Owned is filtered out while Labels remains.
    expect(
      getUnifiedApplicableScopes({
        permission: Permission.IncidentMember,
        supportsOwnedScope: false,
      }),
    ).toEqual([PermissionScope.All, PermissionScope.Labels]);

    // Settings and Billing are project-wide only.
    expect(
      getUnifiedApplicableScopes({
        permission: Permission.SettingsAdmin,
        supportsOwnedScope: true,
      }),
    ).toEqual([PermissionScope.All]);
    expect(
      getUnifiedApplicableScopes({
        permission: Permission.BillingViewer,
        supportsOwnedScope: true,
      }),
    ).toEqual([PermissionScope.All]);
  });

  test("promotes a lone scoped row into editable matrix state and plans label-scoped updates", () => {
    const rows: Array<ProductAccessRow> = [
      {
        id: "row-1",
        permission: Permission.CloudAdmin,
        isBlockPermission: false,
        scope: PermissionScope.Labels,
        labelIds: [LABEL_PROD],
        labels: [{ id: LABEL_PROD, name: "prod" }],
      },
    ];

    const cloudEntry: UnifiedProductAccessEntry =
      getUnifiedProductAccessEntries(rows).find(
        (entry: UnifiedProductAccessEntry): boolean => {
          return entry.product.key === ProductKey.Cloud;
        },
      )!;

    expect(cloudEntry.level).toBe(ProductLevel.Admin);
    expect(cloudEntry.scope).toBe(PermissionScope.Labels);
    expect(cloudEntry.labelIds).toEqual([LABEL_PROD]);
    expect(cloudEntry.isLimitedSomewhere).toBe(false);

    // No-op when keeping the same level, scope, and labels.
    expect(
      isUnifiedNoChange(
        planUnifiedProductAccessChange(cloudEntry, {
          level: ProductLevel.Admin,
          scope: PermissionScope.Labels,
          labelIds: [LABEL_PROD],
        }),
      ),
    ).toBe(true);

    // Adding a second label updates the same-permission row in place without hitting unique constraints.
    const plan: UnifiedProductAccessChange = planUnifiedProductAccessChange(
      cloudEntry,
      {
        level: ProductLevel.Admin,
        scope: PermissionScope.Labels,
        labelIds: [LABEL_PROD, LABEL_EU],
      },
    );

    expect(plan).toEqual({
      create: null,
      update: {
        id: "row-1",
        permission: Permission.CloudAdmin,
        scope: PermissionScope.Labels,
        labelIds: [LABEL_PROD, LABEL_EU],
      },
      delete: [],
    });
  });

  test("maps permissions back to their unified product and level and defines 4 starter presets", () => {
    expect(
      getUnifiedProductLevelOfPermission(Permission.IncidentMember)?.product
        .key,
    ).toBe(ProductKey.Incidents);
    expect(
      getUnifiedProductLevelOfPermission(Permission.TelemetryViewer)?.product
        .key,
    ).toBe("telemetry");
    expect(
      getUnifiedProductLevelOfPermission(Permission.CloudAdmin)?.product.key,
    ).toBe(ProductKey.Cloud);

    expect(
      STARTER_TEAM_PRESETS.map((p: { id: string }) => {
        return p.id;
      }),
    ).toEqual([
      "on-call-responder",
      "status-page-editor",
      "read-only-observer",
      "security-analyst",
    ]);
  });
});
