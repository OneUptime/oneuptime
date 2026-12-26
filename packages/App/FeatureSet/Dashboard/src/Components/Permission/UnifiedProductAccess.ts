import { ROLE_CARD_SUMMARIES } from "./RoleCardSelectOptions";
import { ROLE_AREAS, RoleArea, RoleAreaId, RoleLevel } from "./RoleCatalog";
import {
  LEVEL_DESCRIPTIONS,
  LEVEL_FROM_CUSTOM_ROLE,
  LEVEL_BLOCKED_SOMEWHERE,
  LEVEL_LIMITED_SOMEWHERE,
} from "../Team/TeamProductAccessWords";
import PermissionScope from "Common/Types/Database/AccessControl/PermissionScope";
import PermissionScopeNarrowing from "Common/Types/Database/AccessControl/PermissionScopeNarrowing";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import Permission from "Common/Types/Permission";
import ProductKey from "Common/Types/Product/ProductKey";
import {
  getLevelsOfProduct,
  getProductLevelPermission,
  PRODUCT_LEVELS,
  PRODUCTS_WITH_LEVELS,
  ProductLevel,
} from "Common/Types/Product/ProductLevels";
import { isUnrestrictedPermission } from "Common/UI/Utils/GrantablePermission";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";

/*
 * UNIFIED PRODUCT ACCESS MATRIX (#11685).
 *
 * Unifies all 12 legacy area role groups (RoleCatalog: Incidents, Alerts,
 * Monitors, Status Pages, On-Call, Scheduled Maintenance, Telemetry,
 * Security, Workflows, Runbooks, Settings, Billing — 36 roles) AND all 27
 * ProductLevels products (78 roles) into ONE Product Access Matrix of 39
 * rows (114 product/area roles total; together with the 4 whole-project
 * roles, all 118 built-in roles).
 *
 * Pure and React-free so tests, Teams, API Keys, Custom Roles, and the
 * Effective Permissions inspector all share the exact same model.
 */

export type LegacyGroupedAreaKey =
  | "telemetry"
  | "security"
  | "settings"
  | "billing";

export type UnifiedProductKey = ProductKey | LegacyGroupedAreaKey;

export interface UnifiedProductDefinition {
  key: UnifiedProductKey;
  // English translation key used when no 1:1 menu item supplies the title.
  title: string;
  // Optional subtitle clarifying grouped areas (e.g. Telemetry covers Logs, Metrics, Traces...).
  subtitle?: string | undefined;
  icon: IconProp;
  // Fallback English category when no menu item supplies the localized category.
  fallbackCategory: string;
  /*
   * ProductKey whose MoreMenuItem gives this row its exact menu title, icon
   * and position (set for 35 of the 39 rows; undefined for the 4 grouped
   * areas Telemetry, Security, Settings, Billing).
   */
  menuItemKey?: ProductKey | undefined;
  /*
   * Menu item keys whose category this grouped area joins and whose
   * visibility decides whether the row is hidden (hidden only when every
   * key here is hidden; empty means never hidden).
   */
  menuProductKeys: ReadonlyArray<ProductKey>;
  // Levels offered for this product, least first (Viewer, optional Member, Admin).
  levels: ReadonlyArray<ProductLevel>;
  // Underlying Permission enum for each offered level.
  permissions: Readonly<Partial<Record<ProductLevel, Permission>>>;
  /*
   * Honest per-level description (English translationKey): legacy areas use
   * ROLE_CARD_SUMMARIES (so e.g. Status Page Member/Admin and Workflow
   * Member/Admin state truthfully what they grant), while ProductLevels
   * products use LEVEL_DESCRIPTIONS.
   */
  levelDescriptions: Readonly<Partial<Record<ProductLevel, string>>>;
}

const ROLE_AREA_BY_ID: ReadonlyMap<RoleAreaId, RoleArea> = new Map<
  RoleAreaId,
  RoleArea
>(
  ROLE_AREAS.map((area: RoleArea): [RoleAreaId, RoleArea] => {
    return [area.id, area];
  }),
);

interface LegacyAreaMapping {
  areaId: RoleAreaId;
  key: UnifiedProductKey;
  menuItemKey?: ProductKey | undefined;
  menuProductKeys: ReadonlyArray<ProductKey>;
  fallbackCategory: string;
  subtitle?: string | undefined;
}

const LEGACY_AREA_MAPPINGS: ReadonlyArray<LegacyAreaMapping> = [
  {
    areaId: RoleAreaId.Monitors,
    key: ProductKey.Monitors,
    menuItemKey: ProductKey.Monitors,
    menuProductKeys: [ProductKey.Monitors],
    fallbackCategory: translationKey("Essentials"),
  },
  {
    areaId: RoleAreaId.Incidents,
    key: ProductKey.Incidents,
    menuItemKey: ProductKey.Incidents,
    menuProductKeys: [ProductKey.Incidents],
    fallbackCategory: translationKey("Essentials"),
  },
  {
    areaId: RoleAreaId.Alerts,
    key: ProductKey.Alerts,
    menuItemKey: ProductKey.Alerts,
    menuProductKeys: [ProductKey.Alerts],
    fallbackCategory: translationKey("Essentials"),
  },
  {
    areaId: RoleAreaId.OnCall,
    key: ProductKey.OnCall,
    menuItemKey: ProductKey.OnCall,
    menuProductKeys: [ProductKey.OnCall],
    fallbackCategory: translationKey("Essentials"),
  },
  {
    areaId: RoleAreaId.StatusPages,
    key: ProductKey.StatusPages,
    menuItemKey: ProductKey.StatusPages,
    menuProductKeys: [ProductKey.StatusPages],
    fallbackCategory: translationKey("Essentials"),
  },
  {
    areaId: RoleAreaId.ScheduledMaintenance,
    key: ProductKey.ScheduledMaintenance,
    menuItemKey: ProductKey.ScheduledMaintenance,
    menuProductKeys: [ProductKey.ScheduledMaintenance],
    fallbackCategory: translationKey("Essentials"),
  },
  {
    areaId: RoleAreaId.Telemetry,
    key: "telemetry",
    menuProductKeys: [
      ProductKey.Logs,
      ProductKey.Metrics,
      ProductKey.Traces,
      ProductKey.Profiles,
      ProductKey.Exceptions,
    ],
    fallbackCategory: translationKey("Observability"),
    subtitle: translationKey("Logs, Metrics, Traces, Profiles, and Exceptions"),
  },
  {
    areaId: RoleAreaId.Security,
    key: "security",
    menuProductKeys: [ProductKey.SecurityEvents, ProductKey.DataSecurity],
    fallbackCategory: translationKey("Security"),
    subtitle: translationKey("Security Events and Data Security"),
  },
  {
    areaId: RoleAreaId.Workflows,
    key: ProductKey.Workflows,
    menuItemKey: ProductKey.Workflows,
    menuProductKeys: [ProductKey.Workflows],
    fallbackCategory: translationKey("Dashboards & Automation"),
  },
  {
    areaId: RoleAreaId.Runbooks,
    key: ProductKey.Runbooks,
    menuItemKey: ProductKey.Runbooks,
    menuProductKeys: [ProductKey.Runbooks],
    fallbackCategory: translationKey("Dashboards & Automation"),
  },
  {
    areaId: RoleAreaId.Settings,
    key: "settings",
    menuProductKeys: [],
    fallbackCategory: translationKey("Settings"),
    subtitle: translationKey("Project settings, integrations, and audit logs"),
  },
  {
    areaId: RoleAreaId.Billing,
    key: "billing",
    menuProductKeys: [],
    fallbackCategory: translationKey("Settings"),
    subtitle: translationKey("Plans, invoices, usage, and billing contacts"),
  },
];

const PRODUCT_LEVEL_FALLBACK_METADATA: Readonly<
  Partial<
    Record<ProductKey, { title: string; icon: IconProp; category: string }>
  >
> = {
  [ProductKey.Slos]: {
    title: "SLOs",
    icon: IconProp.Gauge,
    category: "Essentials",
  },
  [ProductKey.Llm]: {
    title: "AI / LLM Observability",
    icon: IconProp.Sparkles,
    category: "Observability",
  },
  [ProductKey.DataObservability]: {
    title: "Data Observability",
    icon: IconProp.TableCells,
    category: "Observability",
  },
  [ProductKey.Code]: {
    title: "Code",
    icon: IconProp.Code,
    category: "Code",
  },
  [ProductKey.Inventory]: {
    title: "Inventory",
    icon: IconProp.Cube,
    category: "Resources",
  },
  [ProductKey.Services]: {
    title: "Services",
    icon: IconProp.SquareStack,
    category: "Resources",
  },
  [ProductKey.Databases]: {
    title: "Databases",
    icon: IconProp.Database,
    category: "Resources",
  },
  [ProductKey.Queues]: {
    title: "Queues",
    icon: IconProp.QueueList,
    category: "Resources",
  },
  [ProductKey.Rum]: {
    title: "Real User Monitoring",
    icon: IconProp.Globe,
    category: "Resources",
  },
  [ProductKey.Hosts]: {
    title: "Hosts",
    icon: IconProp.Server,
    category: "Infrastructure",
  },
  [ProductKey.Kubernetes]: {
    title: "Kubernetes",
    icon: IconProp.Kubernetes,
    category: "Infrastructure",
  },
  [ProductKey.Docker]: {
    title: "Docker",
    icon: IconProp.Docker,
    category: "Infrastructure",
  },
  [ProductKey.DockerSwarm]: {
    title: "Docker Swarm",
    icon: IconProp.DockerSwarm,
    category: "Infrastructure",
  },
  [ProductKey.Podman]: {
    title: "Podman",
    icon: IconProp.Podman,
    category: "Infrastructure",
  },
  [ProductKey.Proxmox]: {
    title: "Proxmox",
    icon: IconProp.Proxmox,
    category: "Infrastructure",
  },
  [ProductKey.OpenStack]: {
    title: "OpenStack",
    icon: IconProp.ServerStack,
    category: "Infrastructure",
  },
  [ProductKey.VMware]: {
    title: "VMware",
    icon: IconProp.VMware,
    category: "Infrastructure",
  },
  [ProductKey.XcpNg]: {
    title: "XCP-ng",
    icon: IconProp.XcpNg,
    category: "Infrastructure",
  },
  [ProductKey.Ceph]: {
    title: "Ceph",
    icon: IconProp.Ceph,
    category: "Infrastructure",
  },
  [ProductKey.StorageArrays]: {
    title: "Storage Arrays",
    icon: IconProp.StorageArray,
    category: "Infrastructure",
  },
  [ProductKey.Network]: {
    title: "Network",
    icon: IconProp.Signal,
    category: "Infrastructure",
  },
  [ProductKey.IoT]: {
    title: "IoT",
    icon: IconProp.IoT,
    category: "Infrastructure",
  },
  [ProductKey.Cloud]: {
    title: "Cloud",
    icon: IconProp.Cloud,
    category: "Cloud",
  },
  [ProductKey.AppPlatforms]: {
    title: "App Platforms",
    icon: IconProp.RocketLaunch,
    category: "Cloud",
  },
  [ProductKey.Serverless]: {
    title: "Serverless",
    icon: IconProp.Bolt,
    category: "Cloud",
  },
  [ProductKey.Dashboards]: {
    title: "Dashboards",
    icon: IconProp.ChartPie,
    category: "Dashboards & Automation",
  },
  [ProductKey.Forms]: {
    title: "Forms",
    icon: IconProp.ClipboardDocumentList,
    category: "Dashboards & Automation",
  },
};

const buildLegacyProductDefinition: (
  mapping: LegacyAreaMapping,
) => UnifiedProductDefinition = (
  mapping: LegacyAreaMapping,
): UnifiedProductDefinition => {
  const area: RoleArea = ROLE_AREA_BY_ID.get(mapping.areaId)!;
  const viewerPerm: Permission = area.roles[RoleLevel.Viewer];
  const memberPerm: Permission = area.roles[RoleLevel.Member];
  const adminPerm: Permission = area.roles[RoleLevel.Admin];

  return {
    key: mapping.key,
    title: area.title,
    subtitle: mapping.subtitle,
    icon: area.icon,
    fallbackCategory: mapping.fallbackCategory,
    menuItemKey: mapping.menuItemKey,
    menuProductKeys: mapping.menuProductKeys,
    levels: [ProductLevel.Viewer, ProductLevel.Member, ProductLevel.Admin],
    permissions: {
      [ProductLevel.Viewer]: viewerPerm,
      [ProductLevel.Member]: memberPerm,
      [ProductLevel.Admin]: adminPerm,
    },
    levelDescriptions: {
      [ProductLevel.Viewer]:
        ROLE_CARD_SUMMARIES[viewerPerm] ||
        LEVEL_DESCRIPTIONS[ProductLevel.Viewer],
      [ProductLevel.Member]:
        ROLE_CARD_SUMMARIES[memberPerm] ||
        LEVEL_DESCRIPTIONS[ProductLevel.Member],
      [ProductLevel.Admin]:
        ROLE_CARD_SUMMARIES[adminPerm] ||
        LEVEL_DESCRIPTIONS[ProductLevel.Admin],
    },
  };
};

const buildProductLevelDefinition: (
  product: ProductKey,
) => UnifiedProductDefinition = (
  product: ProductKey,
): UnifiedProductDefinition => {
  const levels: Array<ProductLevel> = getLevelsOfProduct(product);
  const permissions: Partial<Record<ProductLevel, Permission>> = {};
  const levelDescriptions: Partial<Record<ProductLevel, string>> = {};

  for (const level of levels) {
    const permission: Permission | null = getProductLevelPermission(
      product,
      level,
    );

    if (permission) {
      permissions[level] = permission;
      levelDescriptions[level] = LEVEL_DESCRIPTIONS[level];
    }
  }

  const fallback: { title: string; icon: IconProp; category: string } =
    PRODUCT_LEVEL_FALLBACK_METADATA[product] || {
      title: product,
      icon: IconProp.Squares,
      category: "",
    };

  return {
    key: product,
    title: fallback.title,
    icon: fallback.icon,
    fallbackCategory: fallback.category,
    menuItemKey: product,
    menuProductKeys: [product],
    levels: levels,
    permissions: permissions,
    levelDescriptions: levelDescriptions,
  };
};

// All 39 unified products & legacy areas, in Products menu category order.
export const UNIFIED_PRODUCTS: ReadonlyArray<UnifiedProductDefinition> = [
  // Essentials: Monitors, Incidents, Alerts, On-Call, Status Pages, Scheduled Maintenance, SLOs
  ...LEGACY_AREA_MAPPINGS.slice(0, 6).map(buildLegacyProductDefinition),
  buildProductLevelDefinition(ProductKey.Slos),
  // Observability: Telemetry (Logs/Metrics/Traces/Profiles/Exceptions), LLM, Data Observability
  buildLegacyProductDefinition(LEGACY_AREA_MAPPINGS[6]!),
  buildProductLevelDefinition(ProductKey.Llm),
  buildProductLevelDefinition(ProductKey.DataObservability),
  // Security: Security (Security Events & Data Security)
  buildLegacyProductDefinition(LEGACY_AREA_MAPPINGS[7]!),
  // Code, Resources, Infrastructure, Cloud, Dashboards
  ...PRODUCTS_WITH_LEVELS.filter((product: ProductKey): boolean => {
    return (
      product !== ProductKey.Slos &&
      product !== ProductKey.Llm &&
      product !== ProductKey.DataObservability &&
      product !== ProductKey.Forms
    );
  }).map(buildProductLevelDefinition),
  // Dashboards & Automation: Workflows, Runbooks, Forms
  buildLegacyProductDefinition(LEGACY_AREA_MAPPINGS[8]!),
  buildLegacyProductDefinition(LEGACY_AREA_MAPPINGS[9]!),
  buildProductLevelDefinition(ProductKey.Forms),
  // Settings: Settings, Billing
  buildLegacyProductDefinition(LEGACY_AREA_MAPPINGS[10]!),
  buildLegacyProductDefinition(LEGACY_AREA_MAPPINGS[11]!),
];

const UNIFIED_PRODUCT_BY_KEY: ReadonlyMap<string, UnifiedProductDefinition> =
  new Map<string, UnifiedProductDefinition>(
    UNIFIED_PRODUCTS.map(
      (
        product: UnifiedProductDefinition,
      ): [string, UnifiedProductDefinition] => {
        return [product.key, product];
      },
    ),
  );

const UNIFIED_LEVEL_BY_PERMISSION: ReadonlyMap<
  string,
  { product: UnifiedProductDefinition; level: ProductLevel }
> = ((): Map<
  string,
  { product: UnifiedProductDefinition; level: ProductLevel }
> => {
  const map: Map<
    string,
    { product: UnifiedProductDefinition; level: ProductLevel }
  > = new Map();

  for (const product of UNIFIED_PRODUCTS) {
    for (const level of product.levels) {
      const permission: Permission | undefined = product.permissions[level];

      if (permission) {
        map.set(permission, { product: product, level: level });
      }
    }
  }

  return map;
})();

// All 114 product/area role permissions covered by the Unified Product Access Matrix.
export const UNIFIED_PRODUCT_ACCESS_PERMISSION_VALUES: ReadonlyArray<Permission> =
  UNIFIED_PRODUCTS.flatMap(
    (product: UnifiedProductDefinition): Array<Permission> => {
      return product.levels
        .map((level: ProductLevel): Permission | undefined => {
          return product.permissions[level];
        })
        .filter(
          (permission: Permission | undefined): permission is Permission => {
            return Boolean(permission);
          },
        );
    },
  );

export const getUnifiedProductByKey: (
  key: string,
) => UnifiedProductDefinition | null = (
  key: string,
): UnifiedProductDefinition | null => {
  return UNIFIED_PRODUCT_BY_KEY.get(key) || null;
};

export const getUnifiedProductLevelOfPermission: (
  permission: Permission | string | null | undefined,
) => { product: UnifiedProductDefinition; level: ProductLevel } | null = (
  permission: Permission | string | null | undefined,
): { product: UnifiedProductDefinition; level: ProductLevel } | null => {
  if (!permission) {
    return null;
  }

  return UNIFIED_LEVEL_BY_PERMISSION.get(permission) || null;
};

export const getUnifiedProductPermission: (
  productKey: UnifiedProductKey,
  level: ProductLevel,
) => Permission | null = (
  productKey: UnifiedProductKey,
  level: ProductLevel,
): Permission | null => {
  const product: UnifiedProductDefinition | null =
    getUnifiedProductByKey(productKey);

  return product?.permissions[level] || null;
};

// Scopes accepted by the server for a given product level, respecting whether the surface supports Owned scope.
export const getUnifiedApplicableScopes: (data: {
  permission: Permission;
  supportsOwnedScope: boolean;
}) => Array<PermissionScope> = (data: {
  permission: Permission;
  supportsOwnedScope: boolean;
}): Array<PermissionScope> => {
  const scopes: Array<PermissionScope> = PermissionScopeNarrowing.getScopes(
    data.permission,
  );

  if (data.supportsOwnedScope) {
    return scopes;
  }

  return scopes.filter((scope: PermissionScope): boolean => {
    return scope !== PermissionScope.Owned;
  });
};

export interface ProductAccessLabelRef {
  id: string;
  name?: string | undefined;
  color?: string | undefined;
}

export interface ProductAccessRow {
  id: string;
  permission: Permission | string;
  isBlockPermission: boolean;
  labelIds: Array<string>;
  labels?: Array<ProductAccessLabelRef> | undefined;
  scope?: PermissionScope | string | undefined;
  isFromCustomRole?: boolean | undefined;
}

export interface ManagedAccessRow {
  id: string;
  permission: Permission;
  scope: PermissionScope;
  labelIds: Array<string>;
}

export interface UnifiedProductAccessEntry {
  product: UnifiedProductDefinition;
  levels: Array<ProductLevel>;
  // Active level displayed in the matrix controls (null => No access).
  level: ProductLevel | null;
  // Scope of the displayed level (All, Owned, or Labels).
  scope: PermissionScope;
  // Selected label IDs when scope is Labels.
  labelIds: Array<string>;
  // Display metadata for the selected labels.
  labels: Array<ProductAccessLabelRef>;
  // Direct rows managed (and replaced/cleared) when this row is edited.
  replacedRows: Array<ManagedAccessRow>;
  // True when additional limited rows exist outside the primary row shown here.
  isLimitedSomewhere: boolean;
  // Highest level inherited through a custom role (read-only note).
  levelFromCustomRoles: ProductLevel | null;
  // True when any block row targets this product.
  isBlockedSomewhere: boolean;
}

const higherLevelOf: (
  first: ProductLevel | null,
  second: ProductLevel,
) => ProductLevel = (
  first: ProductLevel | null,
  second: ProductLevel,
): ProductLevel => {
  if (!first) {
    return second;
  }

  return PRODUCT_LEVELS.indexOf(second) > PRODUCT_LEVELS.indexOf(first)
    ? second
    : first;
};

const reachesEveryRecord: (row: ProductAccessRow) => boolean = (
  row: ProductAccessRow,
): boolean => {
  return isUnrestrictedPermission({
    _type: "UserPermission",
    permission: row.permission as Permission,
    labelIds: row.labelIds.map((id: string): ObjectID => {
      return new ObjectID(id);
    }),
    isBlockPermission: false,
    scope: (row.scope as PermissionScope | undefined) || undefined,
  });
};

const effectiveScopeOfRow: (row: ProductAccessRow) => PermissionScope = (
  row: ProductAccessRow,
): PermissionScope => {
  if (reachesEveryRecord(row)) {
    return PermissionScope.All;
  }

  if (row.scope === PermissionScope.Owned && row.labelIds.length === 0) {
    return PermissionScope.Owned;
  }

  if (row.labelIds.length > 0) {
    return PermissionScope.Labels;
  }

  if (row.scope === PermissionScope.Owned) {
    return PermissionScope.Owned;
  }

  return PermissionScope.All;
};

const sortedUnique: (values: ReadonlyArray<string>) => Array<string> = (
  values: ReadonlyArray<string>,
): Array<string> => {
  return [...new Set(values.filter(Boolean))].sort();
};

/*
 * Resolves all 39 unified product/area rows from a team's, API key's, or
 * custom role's permission rows.
 *
 * - When direct whole-project (All) rows exist, shows the highest All level
 *   with scope All; any separate scoped rows remain untouched and are noted
 *   with isLimitedSomewhere = true.
 * - When NO direct whole-project row exists but direct scoped rows (Owned or
 *   Labels) exist, promotes the highest scoped row directly into the matrix
 *   controls so scoped access (e.g. Cloud Admin on label "prod") is visible
 *   and editable in place without dropping into PermissionPicker.
 */
export const getUnifiedProductAccessEntries: (
  rows: ReadonlyArray<ProductAccessRow>,
) => Array<UnifiedProductAccessEntry> = (
  rows: ReadonlyArray<ProductAccessRow>,
): Array<UnifiedProductAccessEntry> => {
  return UNIFIED_PRODUCTS.map(
    (product: UnifiedProductDefinition): UnifiedProductAccessEntry => {
      const wholeProjectRows: Array<{
        row: ProductAccessRow;
        level: ProductLevel;
      }> = [];
      const scopedRows: Array<{
        row: ProductAccessRow;
        level: ProductLevel;
      }> = [];
      let levelFromCustomRoles: ProductLevel | null = null;
      let isBlockedSomewhere: boolean = false;

      for (const row of rows) {
        const match: {
          product: UnifiedProductDefinition;
          level: ProductLevel;
        } | null = getUnifiedProductLevelOfPermission(row.permission);

        if (!match || match.product.key !== product.key) {
          continue;
        }

        if (row.isBlockPermission) {
          isBlockedSomewhere = true;
          continue;
        }

        if (row.isFromCustomRole) {
          levelFromCustomRoles = higherLevelOf(
            levelFromCustomRoles,
            match.level,
          );
          continue;
        }

        if (reachesEveryRecord(row)) {
          wholeProjectRows.push({ row: row, level: match.level });
        } else {
          scopedRows.push({ row: row, level: match.level });
        }
      }

      if (wholeProjectRows.length > 0) {
        let highest: ProductLevel | null = null;

        for (const item of wholeProjectRows) {
          highest = higherLevelOf(highest, item.level);
        }

        return {
          product: product,
          levels: [...product.levels],
          level: highest,
          scope: PermissionScope.All,
          labelIds: [],
          labels: [],
          replacedRows: wholeProjectRows.map(
            (item: {
              row: ProductAccessRow;
              level: ProductLevel;
            }): ManagedAccessRow => {
              return {
                id: item.row.id,
                permission: item.row.permission as Permission,
                scope: PermissionScope.All,
                labelIds: [],
              };
            },
          ),
          isLimitedSomewhere: scopedRows.length > 0,
          levelFromCustomRoles: levelFromCustomRoles,
          isBlockedSomewhere: isBlockedSomewhere,
        };
      }

      if (scopedRows.length > 0) {
        const ranked: Array<{ row: ProductAccessRow; level: ProductLevel }> = [
          ...scopedRows,
        ].sort(
          (
            a: { row: ProductAccessRow; level: ProductLevel },
            b: { row: ProductAccessRow; level: ProductLevel },
          ): number => {
            return (
              PRODUCT_LEVELS.indexOf(b.level) - PRODUCT_LEVELS.indexOf(a.level)
            );
          },
        );
        const primary: { row: ProductAccessRow; level: ProductLevel } =
          ranked[0]!;
        const scope: PermissionScope = effectiveScopeOfRow(primary.row);
        const labelIds: Array<string> =
          scope === PermissionScope.Labels
            ? sortedUnique(primary.row.labelIds)
            : [];

        return {
          product: product,
          levels: [...product.levels],
          level: primary.level,
          scope: scope,
          labelIds: labelIds,
          labels:
            scope === PermissionScope.Labels
              ? primary.row.labels ||
                labelIds.map((id: string): ProductAccessLabelRef => {
                  return { id: id };
                })
              : [],
          replacedRows: [
            {
              id: primary.row.id,
              permission: primary.row.permission as Permission,
              scope: scope,
              labelIds: labelIds,
            },
          ],
          isLimitedSomewhere: scopedRows.length > 1,
          levelFromCustomRoles: levelFromCustomRoles,
          isBlockedSomewhere: isBlockedSomewhere,
        };
      }

      return {
        product: product,
        levels: [...product.levels],
        level: null,
        scope: PermissionScope.All,
        labelIds: [],
        labels: [],
        replacedRows: [],
        isLimitedSomewhere: false,
        levelFromCustomRoles: levelFromCustomRoles,
        isBlockedSomewhere: isBlockedSomewhere,
      };
    },
  );
};

export interface UnifiedProductAccessSelection {
  level: ProductLevel | null;
  scope: PermissionScope;
  labelIds: Array<string>;
}

export interface PlannedProductAccessCreate {
  permission: Permission;
  scope: PermissionScope;
  labelIds: Array<string>;
}

export interface PlannedProductAccessUpdate {
  id: string;
  permission: Permission;
  scope: PermissionScope;
  labelIds: Array<string>;
}

export interface UnifiedProductAccessChange {
  create: PlannedProductAccessCreate | null;
  update: PlannedProductAccessUpdate | null;
  delete: Array<string>;
}

export const planUnifiedProductAccessChange: (
  current: UnifiedProductAccessEntry,
  target: UnifiedProductAccessSelection,
) => UnifiedProductAccessChange = (
  current: UnifiedProductAccessEntry,
  target: UnifiedProductAccessSelection,
): UnifiedProductAccessChange => {
  if (!target.level) {
    return {
      create: null,
      update: null,
      delete: current.replacedRows.map((row: ManagedAccessRow): string => {
        return row.id;
      }),
    };
  }

  const permission: Permission | undefined =
    current.product.permissions[target.level];

  if (!permission) {
    throw new Error(`${current.product.key} has no ${target.level} level.`);
  }

  const applicableScopes: Array<PermissionScope> =
    PermissionScopeNarrowing.getScopes(permission);
  const normalizedScope: PermissionScope = applicableScopes.includes(
    target.scope,
  )
    ? target.scope
    : PermissionScope.All;
  const normalizedLabelIds: Array<string> =
    normalizedScope === PermissionScope.Labels
      ? sortedUnique(target.labelIds)
      : [];
  const labelSig: string = normalizedLabelIds.join(",");

  const kept: ManagedAccessRow | undefined = current.replacedRows.find(
    (row: ManagedAccessRow): boolean => {
      return (
        row.permission === permission &&
        row.scope === normalizedScope &&
        sortedUnique(row.labelIds).join(",") === labelSig
      );
    },
  );

  if (kept) {
    return {
      create: null,
      update: null,
      delete: current.replacedRows
        .filter((row: ManagedAccessRow): boolean => {
          return row !== kept;
        })
        .map((row: ManagedAccessRow): string => {
          return row.id;
        }),
    };
  }

  /*
   * Same permission with a different scope or label set: update the row in
   * place (TeamPermission and ApiKeyPermission enforce uniqueness per
   * permission per team/key, so creating a second row with the same
   * permission before deleting the first would be rejected).
   */
  const samePermissionRow: ManagedAccessRow | undefined =
    current.replacedRows.find((row: ManagedAccessRow): boolean => {
      return row.permission === permission;
    });

  if (samePermissionRow) {
    return {
      create: null,
      update: {
        id: samePermissionRow.id,
        permission: permission,
        scope: normalizedScope,
        labelIds: normalizedLabelIds,
      },
      delete: current.replacedRows
        .filter((row: ManagedAccessRow): boolean => {
          return row !== samePermissionRow;
        })
        .map((row: ManagedAccessRow): string => {
          return row.id;
        }),
    };
  }

  return {
    create: {
      permission: permission,
      scope: normalizedScope,
      labelIds: normalizedLabelIds,
    },
    update: null,
    delete: current.replacedRows.map((row: ManagedAccessRow): string => {
      return row.id;
    }),
  };
};

export const isUnifiedNoChange: (
  change: UnifiedProductAccessChange,
) => boolean = (change: UnifiedProductAccessChange): boolean => {
  return !change.create && !change.update && change.delete.length === 0;
};

export interface AppliedUnifiedChange {
  created: ProductAccessRow | null;
  updated?: ProductAccessRow | null | undefined;
  deletedIds: Array<string>;
}

export const applyUnifiedChange: (
  rows: ReadonlyArray<ProductAccessRow>,
  applied: AppliedUnifiedChange,
) => Array<ProductAccessRow> = (
  rows: ReadonlyArray<ProductAccessRow>,
  applied: AppliedUnifiedChange,
): Array<ProductAccessRow> => {
  const kept: Array<ProductAccessRow> = rows
    .filter((row: ProductAccessRow): boolean => {
      return (
        !applied.deletedIds.includes(row.id) && row.id !== applied.created?.id
      );
    })
    .map((row: ProductAccessRow): ProductAccessRow => {
      if (applied.updated && row.id === applied.updated.id) {
        return applied.updated;
      }

      return row;
    });

  return applied.created ? [...kept, applied.created] : kept;
};

export const getUnifiedProductsChangedBetween: (
  before: ReadonlyArray<ProductAccessRow>,
  after: ReadonlyArray<ProductAccessRow>,
) => Array<UnifiedProductKey> = (
  before: ReadonlyArray<ProductAccessRow>,
  after: ReadonlyArray<ProductAccessRow>,
): Array<UnifiedProductKey> => {
  const signatureOf: (entry: UnifiedProductAccessEntry) => string = (
    entry: UnifiedProductAccessEntry,
  ): string => {
    const ids: Array<string> = entry.replacedRows
      .map((row: ManagedAccessRow): string => {
        return `${row.id}:${row.permission}:${row.scope}:${sortedUnique(row.labelIds).join(",")}`;
      })
      .sort();

    return `${entry.level || ""}|${entry.scope}|${sortedUnique(entry.labelIds).join(",")}|${ids.join(";")}`;
  };

  const afterEntries: Array<UnifiedProductAccessEntry> =
    getUnifiedProductAccessEntries(after);

  return getUnifiedProductAccessEntries(before)
    .filter((entry: UnifiedProductAccessEntry, index: number): boolean => {
      return signatureOf(entry) !== signatureOf(afterEntries[index]!);
    })
    .map((entry: UnifiedProductAccessEntry): UnifiedProductKey => {
      return entry.product.key;
    });
};

export const doesUnifiedEntryHoldAny: (
  entry: UnifiedProductAccessEntry,
) => boolean = (entry: UnifiedProductAccessEntry): boolean => {
  return Boolean(
    entry.level ||
      entry.levelFromCustomRoles ||
      entry.isLimitedSomewhere ||
      entry.isBlockedSomewhere,
  );
};

export const isUnifiedProductHiddenByProject: (
  product: UnifiedProductDefinition,
  hiddenByProject: ReadonlyArray<ProductKey | string>,
) => boolean = (
  product: UnifiedProductDefinition,
  hiddenByProject: ReadonlyArray<ProductKey | string>,
): boolean => {
  if (product.menuProductKeys.length === 0) {
    return false;
  }

  return product.menuProductKeys.every((key: ProductKey): boolean => {
    return hiddenByProject.includes(key);
  });
};

export const getUnifiedEntriesShownFirst: (
  entries: ReadonlyArray<UnifiedProductAccessEntry>,
  hiddenByProject: ReadonlyArray<ProductKey | string>,
) => Array<UnifiedProductAccessEntry> = (
  entries: ReadonlyArray<UnifiedProductAccessEntry>,
  hiddenByProject: ReadonlyArray<ProductKey | string>,
): Array<UnifiedProductAccessEntry> => {
  return entries.filter((entry: UnifiedProductAccessEntry): boolean => {
    return (
      !isUnifiedProductHiddenByProject(entry.product, hiddenByProject) ||
      doesUnifiedEntryHoldAny(entry)
    );
  });
};

export const getUnifiedProductNotes: (
  entry: UnifiedProductAccessEntry,
) => Array<string> = (entry: UnifiedProductAccessEntry): Array<string> => {
  const notes: Array<string> = [];

  if (entry.levelFromCustomRoles) {
    notes.push(LEVEL_FROM_CUSTOM_ROLE[entry.levelFromCustomRoles]);
  }

  if (entry.isLimitedSomewhere) {
    notes.push(LEVEL_LIMITED_SOMEWHERE);
  }

  if (entry.isBlockedSomewhere) {
    notes.push(LEVEL_BLOCKED_SOMEWHERE);
  }

  return notes;
};

export interface UnifiedMenuProduct {
  key?: string | undefined;
  title: string;
  category?: string | undefined;
  isTitleTranslated?: boolean | undefined;
  isCategoryTranslated?: boolean | undefined;
  icon?: IconProp | undefined;
}

export interface UnifiedProductRow<T extends UnifiedMenuProduct> {
  entry: UnifiedProductAccessEntry;
  menuItem: T | undefined;
}

export interface UnifiedProductGroup<T extends UnifiedMenuProduct> {
  category: string;
  isCategoryTranslated: boolean;
  rows: Array<UnifiedProductRow<T>>;
}

/*
 * Groups all 39 unified entries in the Products menu's exact category order:
 * - 1:1 product entries take their exact menu item's position, title, icon
 *   and localized category;
 * - grouped legacy areas (Telemetry, Security, Settings, Billing) join their
 *   matching menu category right where their constituent products appear.
 */
export const groupUnifiedEntriesAsTheMenuDoes: <T extends UnifiedMenuProduct>(
  entries: ReadonlyArray<UnifiedProductAccessEntry>,
  menuItems: ReadonlyArray<T>,
) => Array<UnifiedProductGroup<T>> = <T extends UnifiedMenuProduct>(
  entries: ReadonlyArray<UnifiedProductAccessEntry>,
  menuItems: ReadonlyArray<T>,
): Array<UnifiedProductGroup<T>> => {
  const groups: Array<UnifiedProductGroup<T>> = [];
  const placed: Set<UnifiedProductKey> = new Set<UnifiedProductKey>();

  const groupNamed: (
    category: string,
    isTranslated: boolean,
  ) => UnifiedProductGroup<T> = (
    category: string,
    isTranslated: boolean,
  ): UnifiedProductGroup<T> => {
    let group: UnifiedProductGroup<T> | undefined = groups.find(
      (candidate: UnifiedProductGroup<T>): boolean => {
        return candidate.category === category;
      },
    );

    if (!group) {
      group = {
        category: category,
        isCategoryTranslated: isTranslated,
        rows: [],
      };
      groups.push(group);
    }

    return group;
  };

  // Map grouped areas to the first menu key that anchors them in their category.
  const anchorForGroupedArea: (
    entry: UnifiedProductAccessEntry,
    menuKey: string | undefined,
  ) => boolean = (
    entry: UnifiedProductAccessEntry,
    menuKey: string | undefined,
  ): boolean => {
    if (!menuKey || entry.product.menuItemKey) {
      return false;
    }

    if (entry.product.menuProductKeys.includes(menuKey as ProductKey)) {
      return true;
    }

    if (
      (entry.product.key === "settings" || entry.product.key === "billing") &&
      (menuKey === ProductKey.ProjectSettings ||
        menuKey === ProductKey.Users ||
        menuKey === ProductKey.Teams)
    ) {
      return true;
    }

    return false;
  };

  for (const menuItem of menuItems) {
    // Place any 1:1 entry matching this menu item.
    const directEntry: UnifiedProductAccessEntry | undefined = entries.find(
      (candidate: UnifiedProductAccessEntry): boolean => {
        return candidate.product.menuItemKey === menuItem.key;
      },
    );

    if (directEntry && !placed.has(directEntry.product.key)) {
      placed.add(directEntry.product.key);
      groupNamed(
        menuItem.category || directEntry.product.fallbackCategory,
        Boolean(menuItem.category && menuItem.isCategoryTranslated),
      ).rows.push({
        entry: directEntry,
        menuItem: menuItem,
      });
    }

    // Place any grouped area anchored to this menu item (e.g. Telemetry on Logs, Security on SecurityEvents, Settings/Billing on Users/ProjectSettings).
    for (const candidate of entries) {
      if (
        !placed.has(candidate.product.key) &&
        anchorForGroupedArea(candidate, menuItem.key)
      ) {
        placed.add(candidate.product.key);
        groupNamed(
          menuItem.category || candidate.product.fallbackCategory,
          Boolean(menuItem.category && menuItem.isCategoryTranslated),
        ).rows.push({
          entry: candidate,
          menuItem: undefined,
        });
      }
    }
  }

  for (const entry of entries) {
    if (placed.has(entry.product.key)) {
      continue;
    }

    placed.add(entry.product.key);
    groupNamed(entry.product.fallbackCategory, false).rows.push({
      entry: entry,
      menuItem: undefined,
    });
  }

  return groups;
};

/*
 * 1-CLICK STARTER TEAM ROLE PRESETS (#11685).
 *
 * Common real-world team access bundles admins can apply with a single click
 * on Teams > Permissions, instead of configuring 4–5 separate roles one by one.
 */
export interface StarterTeamPreset {
  id: string;
  title: string;
  description: string;
  icon: IconProp;
  permissions: ReadonlyArray<Permission>;
}

export const STARTER_TEAM_PRESETS: ReadonlyArray<StarterTeamPreset> = [
  {
    id: "on-call-responder",
    title: translationKey("On-Call Responder"),
    description: translationKey(
      "Work incidents and alerts, manage on-call schedules, and view monitors and telemetry.",
    ),
    icon: IconProp.Call,
    permissions: [
      Permission.IncidentMember,
      Permission.AlertMember,
      Permission.OnCallMember,
      Permission.MonitorViewer,
      Permission.TelemetryViewer,
    ],
  },
  {
    id: "status-page-editor",
    title: translationKey("Status Page Editor"),
    description: translationKey(
      "Manage status pages and scheduled maintenance, and view incidents and monitors.",
    ),
    icon: IconProp.CheckCircle,
    permissions: [
      Permission.StatusPageMember,
      Permission.ScheduledMaintenanceMember,
      Permission.IncidentViewer,
      Permission.MonitorViewer,
    ],
  },
  {
    id: "read-only-observer",
    title: translationKey("Read-Only Observer"),
    description: translationKey(
      "Read everything across the project without changing any records or settings.",
    ),
    icon: IconProp.Eye,
    permissions: [Permission.Viewer],
  },
  {
    id: "security-analyst",
    title: translationKey("Security Analyst"),
    description: translationKey(
      "Investigate security events and cases, and view telemetry, cloud, and infrastructure.",
    ),
    icon: IconProp.ShieldExclamation,
    permissions: [
      Permission.SecurityMember,
      Permission.TelemetryViewer,
      Permission.CloudViewer,
      Permission.KubernetesViewer,
      Permission.HostViewer,
    ],
  },
];

export const NON_OPERATIONAL_PRODUCT_KEYS: ReadonlyArray<UnifiedProductKey> = [
  "settings",
  "billing",
];

// All 37 operational products (everything except Settings and Billing).
export const OPERATIONAL_PRODUCT_KEYS: ReadonlyArray<UnifiedProductKey> =
  UNIFIED_PRODUCTS.map(
    (product: UnifiedProductDefinition): UnifiedProductKey => {
      return product.key;
    },
  ).filter((key: UnifiedProductKey): boolean => {
    return !NON_OPERATIONAL_PRODUCT_KEYS.includes(key);
  });

/*
 * Expands ProjectMember into individual per-product permissions so admins can
 * remove or adjust a single product (e.g. Status Pages) without adding a
 * global Block permission that overrides other teams (#20359).
 */
export const PROJECT_MEMBER_BY_PRODUCT_PRESET: StarterTeamPreset = {
  id: "project-member-by-product",
  title: translationKey("Project Member (by product)"),
  description: translationKey(
    "Set every operational product to Member so you can clear or adjust individual ones, such as Status Pages.",
  ),
  icon: IconProp.Team,
  permissions: UNIFIED_PRODUCTS.filter(
    (product: UnifiedProductDefinition): boolean => {
      return OPERATIONAL_PRODUCT_KEYS.includes(product.key);
    },
  )
    .map((product: UnifiedProductDefinition): Permission | undefined => {
      return (
        product.permissions[ProductLevel.Member] ||
        product.permissions[ProductLevel.Viewer]
      );
    })
    .filter((permission: Permission | undefined): permission is Permission => {
      return Boolean(permission);
    }),
};

export const TEAM_PRODUCT_ACCESS_PRESETS: ReadonlyArray<StarterTeamPreset> = [
  ...STARTER_TEAM_PRESETS,
  PROJECT_MEMBER_BY_PRODUCT_PRESET,
];

export const CUSTOM_ROLE_STARTER_PRESETS: ReadonlyArray<StarterTeamPreset> = [
  PROJECT_MEMBER_BY_PRODUCT_PRESET,
  ...STARTER_TEAM_PRESETS,
];

export const API_KEY_STARTER_PRESETS: ReadonlyArray<StarterTeamPreset> = [
  PROJECT_MEMBER_BY_PRODUCT_PRESET,
  ...STARTER_TEAM_PRESETS,
];

export interface BulkPlannedAction {
  productKey: UnifiedProductKey;
  change: UnifiedProductAccessChange;
}

export interface BulkSkippedProduct {
  productKey: UnifiedProductKey;
  permission: Permission;
}

export interface BulkUnifiedPlanResult {
  actions: Array<BulkPlannedAction>;
  skippedUngrantable: Array<BulkSkippedProduct>;
}

/*
 * Plans bulk Level + Scope/Labels changes across multiple products in the
 * Unified Product Access Matrix (#20359).
 *
 * - Products without Member (AI / LLM, Inventory, Forms) map Member -> Viewer.
 * - Products/surfaces that do not support the chosen scope fall back to All.
 * - Products the caller may not grant are skipped and returned separately.
 */
export const planBulkUnifiedProductAccessChanges: (data: {
  entries: ReadonlyArray<UnifiedProductAccessEntry>;
  selectedProductKeys: ReadonlySet<UnifiedProductKey>;
  targetLevel: ProductLevel | null;
  targetScope: PermissionScope;
  targetLabelIds: ReadonlyArray<string>;
  supportsOwnedScope: boolean;
  mayGive: (permission: Permission) => boolean;
}) => BulkUnifiedPlanResult = (data: {
  entries: ReadonlyArray<UnifiedProductAccessEntry>;
  selectedProductKeys: ReadonlySet<UnifiedProductKey>;
  targetLevel: ProductLevel | null;
  targetScope: PermissionScope;
  targetLabelIds: ReadonlyArray<string>;
  supportsOwnedScope: boolean;
  mayGive: (permission: Permission) => boolean;
}): BulkUnifiedPlanResult => {
  const actions: Array<BulkPlannedAction> = [];
  const skippedUngrantable: Array<BulkSkippedProduct> = [];

  for (const entry of data.entries) {
    if (!data.selectedProductKeys.has(entry.product.key)) {
      continue;
    }

    if (data.targetLevel === null) {
      const clearChange: UnifiedProductAccessChange =
        planUnifiedProductAccessChange(entry, {
          level: null,
          scope: PermissionScope.All,
          labelIds: [],
        });

      if (!isUnifiedNoChange(clearChange)) {
        actions.push({
          productKey: entry.product.key,
          change: clearChange,
        });
      }

      continue;
    }

    const effectiveLevel: ProductLevel | null = entry.product.levels.includes(
      data.targetLevel,
    )
      ? data.targetLevel
      : data.targetLevel === ProductLevel.Member &&
          entry.product.levels.includes(ProductLevel.Viewer)
        ? ProductLevel.Viewer
        : null;

    if (!effectiveLevel) {
      continue;
    }

    const permission: Permission | undefined =
      entry.product.permissions[effectiveLevel];

    if (!permission) {
      continue;
    }

    if (entry.level !== effectiveLevel && !data.mayGive(permission)) {
      skippedUngrantable.push({
        productKey: entry.product.key,
        permission: permission,
      });
      continue;
    }

    const applicableScopes: Array<PermissionScope> = getUnifiedApplicableScopes(
      {
        permission: permission,
        supportsOwnedScope: data.supportsOwnedScope,
      },
    );
    const effectiveScope: PermissionScope = applicableScopes.includes(
      data.targetScope,
    )
      ? data.targetScope
      : PermissionScope.All;
    const effectiveLabelIds: Array<string> =
      effectiveScope === PermissionScope.Labels ? [...data.targetLabelIds] : [];

    const change: UnifiedProductAccessChange = planUnifiedProductAccessChange(
      entry,
      {
        level: effectiveLevel,
        scope: effectiveScope,
        labelIds: effectiveLabelIds,
      },
    );

    if (!isUnifiedNoChange(change)) {
      actions.push({
        productKey: entry.product.key,
        change: change,
      });
    }
  }

  return {
    actions: actions,
    skippedUngrantable: skippedUngrantable,
  };
};

// Additional words introduced by the Unified Product Access Matrix & presets.
export const UNIFIED_PRODUCT_ACCESS_WORDS: ReadonlyArray<string> = [
  translationKey("All resources"),
  translationKey("Owned resources"),
  translationKey("Specific labels"),
  translationKey("Select labels"),
  translationKey("Pick at least one label to apply this scope."),
  translationKey("Filter products..."),
  translationKey("No products match your filter."),
  translationKey("Starter Team Presets"),
  translationKey(
    "Apply a common role bundle in one click. Existing permissions are kept.",
  ),
  translationKey("Apply Preset"),
  translationKey("Applied"),
  translationKey("Applying..."),
  translationKey(
    "Some roles in this preset are above your permissions to grant.",
  ),
  translationKey("Bulk edit"),
  translationKey("Done"),
  translationKey("Apply"),
  translationKey("Operational products"),
  translationKey("All visible"),
  translationKey("Clear selection"),
  translationKey("Select category"),
  translationKey("Deselect category"),
  translationKey("{{count}} product selected"),
  translationKey("{{count}} products selected"),
  translationKey("Skipped {{count}} product you cannot grant."),
  translationKey("Skipped {{count}} products you cannot grant."),
  translationKey("Select {{name}}"),
  translationKey("Level"),
  translationKey("Scope"),
  translationKey("Labels"),
  translationKey("Logs, Metrics, Traces, Profiles, and Exceptions"),
  translationKey("Security Events and Data Security"),
  translationKey("Project settings, integrations, and audit logs"),
  translationKey("Plans, invoices, usage, and billing contacts"),
  PROJECT_MEMBER_BY_PRODUCT_PRESET.title,
  PROJECT_MEMBER_BY_PRODUCT_PRESET.description,
  ...STARTER_TEAM_PRESETS.flatMap(
    (preset: StarterTeamPreset): Array<string> => {
      return [preset.title, preset.description];
    },
  ),
];
