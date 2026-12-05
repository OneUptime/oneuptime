import {
  getUnifiedProductLevelOfPermission,
  ProductAccessLabelRef,
  UNIFIED_PRODUCTS,
  UnifiedProductDefinition,
} from "./UnifiedProductAccess";
import { WHOLE_PROJECT_ROLES, WholeProjectRole } from "./RoleCatalog";
import PermissionScope from "Common/Types/Database/AccessControl/PermissionScope";
import Dictionary from "Common/Types/Dictionary";
import Permission, { PermissionProps } from "Common/Types/Permission";
import { PermissionHelper } from "Common/Types/PermissionHelper";
import {
  PRODUCT_LEVELS,
  ProductLevel,
} from "Common/Types/Product/ProductLevels";

/*
 * EFFECTIVE PERMISSIONS RESOLVER (#11685).
 *
 * Pure, React-free computation that resolves a user's or team's effective
 * access across:
 *   - whole-project roles (Owner, Admin, Member, Viewer),
 *   - all 39 unified products & legacy areas,
 *   - label / owned scopes,
 *   - inherited teams & custom roles,
 *   - granular permissions,
 *   - and active Block permissions — explicitly naming WHICH team grants or
 *     blocks every access entry.
 */

export interface EffectiveTeamMembership {
  teamId: string;
  teamName: string;
  hasAcceptedInvitation: boolean;
}

export interface EffectivePermissionRowInput {
  id: string;
  permission: Permission;
  isBlockPermission: boolean;
  scope?: PermissionScope | string | undefined;
  labels: Array<ProductAccessLabelRef>;
  teamId: string;
  teamName: string;
  customRoleId?: string | undefined;
  customRoleName?: string | undefined;
}

export interface PermissionSourceRef {
  teamId: string;
  teamName: string;
  customRoleId?: string | undefined;
  customRoleName?: string | undefined;
  scope: PermissionScope;
  labels: Array<ProductAccessLabelRef>;
}

export interface ResolvedBlockEntry {
  id: string;
  permission: Permission;
  title: string;
  group: string;
  teamId: string;
  teamName: string;
  scope: PermissionScope;
  labels: Array<ProductAccessLabelRef>;
  isProjectWideBlock: boolean;
}

export interface ResolvedWholeProjectRole {
  permission: Permission;
  title: string;
  sources: Array<PermissionSourceRef>;
  blockedBy: Array<ResolvedBlockEntry>;
  isFullyBlocked: boolean;
}

export type EffectiveLevel = "Owner" | ProductLevel;

export interface ResolvedProductGrant {
  level: EffectiveLevel;
  permission: Permission;
  permissionTitle: string;
  isInheritedFromWholeProject: boolean;
  source: PermissionSourceRef;
}

export interface ResolvedProductAccess {
  product: UnifiedProductDefinition;
  effectiveLevel: EffectiveLevel | null;
  directGrants: Array<ResolvedProductGrant>;
  inheritedGrants: Array<ResolvedProductGrant>;
  blocks: Array<ResolvedBlockEntry>;
  hasActiveBlock: boolean;
}

export interface ResolvedGranularPermission {
  permission: Permission;
  title: string;
  group: string;
  sources: Array<PermissionSourceRef>;
  blocks: Array<ResolvedBlockEntry>;
  isFullyBlocked: boolean;
}

export interface InheritedCustomRoleRef {
  customRoleId: string;
  customRoleName: string;
  teamId: string;
  teamName: string;
}

export interface EffectivePermissionsSummary {
  activeTeams: Array<EffectiveTeamMembership>;
  pendingTeams: Array<EffectiveTeamMembership>;
  inheritedCustomRoles: Array<InheritedCustomRoleRef>;
  wholeProjectRoles: Array<ResolvedWholeProjectRole>;
  productAccess: Array<ResolvedProductAccess>;
  granularPermissions: Array<ResolvedGranularPermission>;
  activeBlocks: Array<ResolvedBlockEntry>;
  counts: {
    activeProducts: number;
    wholeProjectRoles: number;
    granularPermissions: number;
    activeBlocks: number;
    activeTeams: number;
    customRoles: number;
  };
}

const WHOLE_PROJECT_PERMISSION_SET: Set<Permission> = new Set<Permission>(
  WHOLE_PROJECT_ROLES.map((role: WholeProjectRole): Permission => {
    return role.permission;
  }),
);

const LEVEL_RANK: Readonly<Record<EffectiveLevel, number>> = {
  [ProductLevel.Viewer]: 1,
  [ProductLevel.Member]: 2,
  [ProductLevel.Admin]: 3,
  Owner: 4,
};

const higherEffectiveLevel: (
  a: EffectiveLevel | null,
  b: EffectiveLevel,
) => EffectiveLevel = (
  a: EffectiveLevel | null,
  b: EffectiveLevel,
): EffectiveLevel => {
  if (!a) {
    return b;
  }

  return LEVEL_RANK[b] > LEVEL_RANK[a] ? b : a;
};

const normalizeScope: (
  scope: PermissionScope | string | undefined,
  labels: Array<ProductAccessLabelRef>,
) => PermissionScope = (
  scope: PermissionScope | string | undefined,
  labels: Array<ProductAccessLabelRef>,
): PermissionScope => {
  if (labels.length > 0) {
    return PermissionScope.Labels;
  }

  if (scope === PermissionScope.Owned) {
    return PermissionScope.Owned;
  }

  return PermissionScope.All;
};

const wholeProjectRoleToProductLevel: (
  permission: Permission,
  productKey: string,
  productLevels: ReadonlyArray<ProductLevel>,
) => EffectiveLevel | null = (
  permission: Permission,
  productKey: string,
  productLevels: ReadonlyArray<ProductLevel>,
): EffectiveLevel | null => {
  if (permission === Permission.ProjectOwner) {
    return "Owner";
  }

  // ProjectAdmin covers every product EXCEPT Billing (Owner / Billing roles only).
  if (permission === Permission.ProjectAdmin) {
    if (productKey === "billing") {
      return null;
    }

    return ProductLevel.Admin;
  }

  // ProjectMember covers operational products (not Settings or Billing).
  if (permission === Permission.ProjectMember) {
    if (productKey === "settings" || productKey === "billing") {
      return null;
    }

    if (productLevels.includes(ProductLevel.Member)) {
      return ProductLevel.Member;
    }

    return ProductLevel.Viewer;
  }

  // Viewer reads across operational products (not Billing).
  if (permission === Permission.Viewer) {
    if (productKey === "billing") {
      return null;
    }

    return ProductLevel.Viewer;
  }

  return null;
};

export const resolveEffectivePermissions: (data: {
  memberships?: ReadonlyArray<EffectiveTeamMembership> | undefined;
  permissionRows: ReadonlyArray<EffectivePermissionRowInput>;
}) => EffectivePermissionsSummary = (data: {
  memberships?: ReadonlyArray<EffectiveTeamMembership> | undefined;
  permissionRows: ReadonlyArray<EffectivePermissionRowInput>;
}): EffectivePermissionsSummary => {
  const propsByPermission: Dictionary<PermissionProps> =
    PermissionHelper.getAllPermissionPropsAsDictionary();

  const titleOf: (permission: Permission) => string = (
    permission: Permission,
  ): string => {
    return propsByPermission[permission]?.title || permission;
  };

  const groupOf: (permission: Permission) => string = (
    permission: Permission,
  ): string => {
    return propsByPermission[permission]?.group || "";
  };

  const memberships: ReadonlyArray<EffectiveTeamMembership> =
    data.memberships || [];
  const activeTeams: Array<EffectiveTeamMembership> = memberships.filter(
    (m: EffectiveTeamMembership): boolean => {
      return m.hasAcceptedInvitation;
    },
  );
  const pendingTeams: Array<EffectiveTeamMembership> = memberships.filter(
    (m: EffectiveTeamMembership): boolean => {
      return !m.hasAcceptedInvitation;
    },
  );

  const pendingTeamIds: Set<string> = new Set<string>(
    pendingTeams.map((team: EffectiveTeamMembership): string => {
      return team.teamId;
    }),
  );

  // Only accepted team memberships grant or block permissions.
  const effectiveRows: Array<EffectivePermissionRowInput> =
    data.permissionRows.filter((row: EffectivePermissionRowInput): boolean => {
      return !pendingTeamIds.has(row.teamId);
    });

  // Collect deduplicated custom roles contributing permissions.
  const customRoleMap: Map<string, InheritedCustomRoleRef> = new Map();

  for (const row of effectiveRows) {
    if (row.customRoleId) {
      const key: string = `${row.teamId}:${row.customRoleId}`;

      if (!customRoleMap.has(key)) {
        customRoleMap.set(key, {
          customRoleId: row.customRoleId,
          customRoleName: row.customRoleName || "Custom Role",
          teamId: row.teamId,
          teamName: row.teamName,
        });
      }
    }
  }

  const inheritedCustomRoles: Array<InheritedCustomRoleRef> = Array.from(
    customRoleMap.values(),
  );

  // Separate block rows from allow rows.
  const activeBlocks: Array<ResolvedBlockEntry> = [];
  const blocksByPermission: Map<
    Permission,
    Array<ResolvedBlockEntry>
  > = new Map();
  const allowRows: Array<EffectivePermissionRowInput> = [];

  for (const row of effectiveRows) {
    const scope: PermissionScope = normalizeScope(row.scope, row.labels);

    if (row.isBlockPermission) {
      const blockEntry: ResolvedBlockEntry = {
        id: row.id,
        permission: row.permission,
        title: titleOf(row.permission),
        group: groupOf(row.permission),
        teamId: row.teamId,
        teamName: row.teamName,
        scope: scope,
        labels: row.labels,
        isProjectWideBlock: row.labels.length === 0,
      };

      activeBlocks.push(blockEntry);
      const list: Array<ResolvedBlockEntry> =
        blocksByPermission.get(row.permission) || [];
      list.push(blockEntry);
      blocksByPermission.set(row.permission, list);
    } else {
      allowRows.push(row);
    }
  }

  // 1. Resolve whole-project roles.
  const wholeProjectRoles: Array<ResolvedWholeProjectRole> = [];

  for (const role of WHOLE_PROJECT_ROLES) {
    const sources: Array<PermissionSourceRef> = allowRows
      .filter((row: EffectivePermissionRowInput): boolean => {
        return row.permission === role.permission;
      })
      .map((row: EffectivePermissionRowInput): PermissionSourceRef => {
        return {
          teamId: row.teamId,
          teamName: row.teamName,
          customRoleId: row.customRoleId,
          customRoleName: row.customRoleName,
          scope: normalizeScope(row.scope, row.labels),
          labels: row.labels,
        };
      });

    const blockedBy: Array<ResolvedBlockEntry> =
      blocksByPermission.get(role.permission) || [];

    if (sources.length > 0 || blockedBy.length > 0) {
      const isFullyBlocked: boolean = blockedBy.some(
        (block: ResolvedBlockEntry): boolean => {
          return block.isProjectWideBlock;
        },
      );

      wholeProjectRoles.push({
        permission: role.permission,
        title: titleOf(role.permission),
        sources: sources,
        blockedBy: blockedBy,
        isFullyBlocked: isFullyBlocked,
      });
    }
  }

  // 2. Resolve all 39 unified product/area rows.
  const directGrantsByProduct: Map<
    string,
    Array<ResolvedProductGrant>
  > = new Map();
  const blocksByProduct: Map<string, Array<ResolvedBlockEntry>> = new Map();
  const granularByPermission: Map<
    Permission,
    Array<PermissionSourceRef>
  > = new Map();

  for (const row of allowRows) {
    if (WHOLE_PROJECT_PERMISSION_SET.has(row.permission)) {
      continue;
    }

    const productMatch: {
      product: UnifiedProductDefinition;
      level: ProductLevel;
    } | null = getUnifiedProductLevelOfPermission(row.permission);

    const source: PermissionSourceRef = {
      teamId: row.teamId,
      teamName: row.teamName,
      customRoleId: row.customRoleId,
      customRoleName: row.customRoleName,
      scope: normalizeScope(row.scope, row.labels),
      labels: row.labels,
    };

    if (productMatch) {
      const list: Array<ResolvedProductGrant> =
        directGrantsByProduct.get(productMatch.product.key) || [];
      list.push({
        level: productMatch.level,
        permission: row.permission,
        permissionTitle: titleOf(row.permission),
        isInheritedFromWholeProject: false,
        source: source,
      });
      directGrantsByProduct.set(productMatch.product.key, list);
    } else {
      const list: Array<PermissionSourceRef> =
        granularByPermission.get(row.permission) || [];
      list.push(source);
      granularByPermission.set(row.permission, list);
    }
  }

  for (const block of activeBlocks) {
    const productMatch: {
      product: UnifiedProductDefinition;
      level: ProductLevel;
    } | null = getUnifiedProductLevelOfPermission(block.permission);

    if (productMatch) {
      const list: Array<ResolvedBlockEntry> =
        blocksByProduct.get(productMatch.product.key) || [];
      list.push(block);
      blocksByProduct.set(productMatch.product.key, list);
    }
  }

  const productAccess: Array<ResolvedProductAccess> = UNIFIED_PRODUCTS.map(
    (product: UnifiedProductDefinition): ResolvedProductAccess => {
      const directGrants: Array<ResolvedProductGrant> = (
        directGrantsByProduct.get(product.key) || []
      ).sort((a: ResolvedProductGrant, b: ResolvedProductGrant): number => {
        return LEVEL_RANK[b.level] - LEVEL_RANK[a.level];
      });

      const inheritedGrants: Array<ResolvedProductGrant> = [];
      const productBlocks: Array<ResolvedBlockEntry> = [
        ...(blocksByProduct.get(product.key) || []),
      ];

      for (const wpRole of wholeProjectRoles) {
        const mappedLevel: EffectiveLevel | null =
          wholeProjectRoleToProductLevel(
            wpRole.permission,
            product.key,
            product.levels,
          );

        if (!mappedLevel) {
          continue;
        }

        for (const block of wpRole.blockedBy) {
          if (
            !productBlocks.some((existing: ResolvedBlockEntry): boolean => {
              return existing.id === block.id;
            })
          ) {
            productBlocks.push(block);
          }
        }

        if (wpRole.isFullyBlocked) {
          continue;
        }

        for (const source of wpRole.sources) {
          inheritedGrants.push({
            level: mappedLevel,
            permission: wpRole.permission,
            permissionTitle: wpRole.title,
            isInheritedFromWholeProject: true,
            source: source,
          });
        }
      }

      const projectWideBlockedPermissions: Set<Permission> =
        new Set<Permission>(
          productBlocks
            .filter((block: ResolvedBlockEntry): boolean => {
              return block.isProjectWideBlock;
            })
            .map((block: ResolvedBlockEntry): Permission => {
              return block.permission;
            }),
        );

      let effectiveLevel: EffectiveLevel | null = null;

      for (const grant of [...directGrants, ...inheritedGrants]) {
        if (projectWideBlockedPermissions.has(grant.permission)) {
          continue;
        }

        effectiveLevel = higherEffectiveLevel(effectiveLevel, grant.level);
      }

      // When a product-wide block blocks a level and no higher unblocked level exists, mark it cleanly.
      const hasActiveBlock: boolean = productBlocks.length > 0;

      // Also sort direct product levels cleanly (highest first).
      return {
        product: product,
        effectiveLevel: effectiveLevel,
        directGrants: directGrants,
        inheritedGrants: inheritedGrants,
        blocks: productBlocks,
        hasActiveBlock: hasActiveBlock,
      };
    },
  );

  // 3. Resolve granular (non-role, non-product-level) permissions.
  const granularPermissions: Array<ResolvedGranularPermission> = Array.from(
    granularByPermission.entries(),
  )
    .map(
      ([permission, sources]: [
        Permission,
        Array<PermissionSourceRef>,
      ]): ResolvedGranularPermission => {
        const blocks: Array<ResolvedBlockEntry> =
          blocksByPermission.get(permission) || [];
        const isFullyBlocked: boolean = blocks.some(
          (block: ResolvedBlockEntry): boolean => {
            return block.isProjectWideBlock;
          },
        );

        return {
          permission: permission,
          title: titleOf(permission),
          group: groupOf(permission),
          sources: sources,
          blocks: blocks,
          isFullyBlocked: isFullyBlocked,
        };
      },
    )
    .sort(
      (
        a: ResolvedGranularPermission,
        b: ResolvedGranularPermission,
      ): number => {
        const groupCmp: number = a.group.localeCompare(b.group);

        return groupCmp !== 0 ? groupCmp : a.title.localeCompare(b.title);
      },
    );

  // Sort PRODUCT_LEVELS reference check keeps import live for level ordering.
  const activeProductsCount: number = productAccess.filter(
    (item: ResolvedProductAccess): boolean => {
      return (
        item.effectiveLevel !== null ||
        item.directGrants.length > 0 ||
        item.hasActiveBlock
      );
    },
  ).length;

  const activeWholeProjectCount: number = wholeProjectRoles.filter(
    (role: ResolvedWholeProjectRole): boolean => {
      return role.sources.length > 0 && !role.isFullyBlocked;
    },
  ).length;

  void PRODUCT_LEVELS;

  return {
    activeTeams: activeTeams,
    pendingTeams: pendingTeams,
    inheritedCustomRoles: inheritedCustomRoles,
    wholeProjectRoles: wholeProjectRoles,
    productAccess: productAccess,
    granularPermissions: granularPermissions,
    activeBlocks: activeBlocks,
    counts: {
      activeProducts: activeProductsCount,
      wholeProjectRoles: activeWholeProjectCount,
      granularPermissions: granularPermissions.length,
      activeBlocks: activeBlocks.length,
      activeTeams: activeTeams.length,
      customRoles: inheritedCustomRoles.length,
    },
  };
};
