import ProductAccessMatrix from "../Permission/ProductAccessMatrix";
import {
  buildProductAccessLabelRefs,
  serializeLabelIdsForUpdate,
} from "../Permission/ProductAccessLabelSerializer";
import {
  ProductAccessLabelRef,
  ProductAccessRow,
  TEAM_PRODUCT_ACCESS_PRESETS,
  UNIFIED_PRODUCT_ACCESS_PERMISSION_VALUES,
} from "../Permission/UnifiedProductAccess";
import { TeamProductLevel } from "./TeamProductLevels";
import {
  LEVEL_DESCRIPTIONS,
  LEVEL_NOT_YOURS_TO_GIVE,
  LEVEL_TITLES,
  PRODUCT_ACCESS_DESCRIPTION,
} from "./TeamProductAccessWords";
import Label from "Common/Models/DatabaseModels/Label";
import TeamPermission from "Common/Models/DatabaseModels/TeamPermission";
import Includes from "Common/Types/BaseDatabase/Includes";
import PermissionScope from "Common/Types/Database/AccessControl/PermissionScope";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import ObjectID from "Common/Types/ObjectID";
import Permission from "Common/Types/Permission";
import {
  getProductLevelPermission,
  ProductLevel,
} from "Common/Types/Product/ProductLevels";
import { DropdownOption } from "Common/UI/Components/Dropdown/Dropdown";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import PermissionGate, {
  ModelAction,
  PermissionGateResult,
} from "Common/UI/Utils/PermissionGate";
import ProjectUtil from "Common/UI/Utils/Project";
import React, { FunctionComponent, ReactElement, useCallback } from "react";

/*
 * A TEAM'S PRODUCT ACCESS: EVERY PRODUCT AND AREA, ON ONE CARD (#10289, #11685).
 *
 * Uses the unified ProductAccessMatrix so all 39 products and legacy areas
 * (Incidents, Alerts, Monitors, Status Pages, On-Call, Scheduled Maintenance,
 * Telemetry, Security, Workflows, Runbooks, Settings, Billing, plus all 27
 * ProductLevels products) are configured in one place with per-row scope
 * (All / Owned / Labels) and 1-click starter team presets.
 */

export const TEAM_PRODUCT_ACCESS_TEST_ID: string = "team-product-access";

// A product's row; its list is `${row}-level`, its "Saved" `${row}-status`.
export const getTeamProductAccessRowTestId: (product: string) => string = (
  product: string,
): string => {
  return `${TEAM_PRODUCT_ACCESS_TEST_ID}-${product}`;
};

export interface ComponentProps {
  teamId: ObjectID;
  // Changes whenever the permissions table changes a row: read again.
  refreshToggle?: string | undefined;
  // Called once a level or preset is saved, so the permissions table reads again.
  onLevelChange?: (() => void) | undefined;
}

// Preserved helper for callers/tests inspecting ProductLevels options.
export const getProductLevelOptions: (data: {
  entry: TeamProductLevel;
  mayGive: (permission: Permission) => boolean;
}) => Array<DropdownOption> = (data: {
  entry: TeamProductLevel;
  mayGive: (permission: Permission) => boolean;
}): Array<DropdownOption> => {
  return data.entry.levels.map((level: ProductLevel): DropdownOption => {
    const permission: Permission = getProductLevelPermission(
      data.entry.product,
      level,
    )!;
    const isOffered: boolean =
      data.entry.level === level || data.mayGive(permission);

    return {
      value: level,
      label: LEVEL_TITLES[level],
      description: isOffered
        ? LEVEL_DESCRIPTIONS[level]
        : LEVEL_NOT_YOURS_TO_GIVE,
      isDisabled: !isOffered,
    };
  });
};

// Load all 114 unified product/area roles plus Viewer (for the Read-Only Observer preset).
const TEAM_MATRIX_PERMISSIONS: ReadonlyArray<Permission> = [
  ...UNIFIED_PRODUCT_ACCESS_PERMISSION_VALUES,
  Permission.Viewer,
];

const TeamProductAccess: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const teamIdStr: string = props.teamId.toString();

  const loadRows: () => Promise<Array<ProductAccessRow>> =
    useCallback(async (): Promise<Array<ProductAccessRow>> => {
      const result: ListResult<TeamPermission> =
        await ModelAPI.getList<TeamPermission>({
          modelType: TeamPermission,
          query: {
            teamId: new ObjectID(teamIdStr),
            projectId: ProjectUtil.getCurrentProjectId()!,
            permission: new Includes([...TEAM_MATRIX_PERMISSIONS]),
          },
          select: {
            _id: true,
            permission: true,
            isBlockPermission: true,
            scope: true,
            labels: { _id: true, name: true, color: true },
            teamCustomRoleId: true,
          },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          sort: {},
        });

      return result.data.map((row: TeamPermission): ProductAccessRow => {
        const labels: Array<ProductAccessLabelRef> = (row.labels || []).map(
          (label: Label): ProductAccessLabelRef => {
            return {
              id: label.id?.toString() || "",
              name: label.name || undefined,
              color: label.color?.toString() || undefined,
            };
          },
        );

        return {
          id: row.id?.toString() || "",
          permission: row.permission!,
          isBlockPermission: Boolean(row.isBlockPermission),
          labelIds: labels
            .map((label: ProductAccessLabelRef): string => {
              return label.id;
            })
            .filter(Boolean),
          labels: labels,
          scope: row.scope,
          isFromCustomRole: Boolean(row.teamCustomRoleId),
        };
      });
    }, [teamIdStr]);

  const createRow: (data: {
    permission: Permission;
    scope: PermissionScope;
    labelIds: Array<string>;
    labels?: Array<ProductAccessLabelRef> | undefined;
  }) => Promise<ProductAccessRow> = useCallback(
    async (data: {
      permission: Permission;
      scope: PermissionScope;
      labelIds: Array<string>;
      labels?: Array<ProductAccessLabelRef> | undefined;
    }): Promise<ProductAccessRow> => {
      const row: TeamPermission = new TeamPermission();
      row.teamId = new ObjectID(teamIdStr);
      row.projectId = ProjectUtil.getCurrentProjectId()!;
      row.permission = data.permission;
      row.isBlockPermission = false;
      row.scope = data.scope;

      if (data.scope === PermissionScope.Labels && data.labelIds.length > 0) {
        row.labels = data.labelIds.map((id: string): Label => {
          const label: Label = new Label();
          label.id = new ObjectID(id);
          return label;
        });
      }

      const response: { data: unknown } = await ModelAPI.create({
        model: row,
        modelType: TeamPermission,
      });
      const id: string =
        (response.data as TeamPermission | undefined)?.id?.toString() || "";
      const labelIds: Array<string> =
        data.scope === PermissionScope.Labels ? [...data.labelIds] : [];

      return {
        id: id,
        permission: data.permission,
        isBlockPermission: false,
        scope: data.scope,
        labelIds: labelIds,
        labels:
          data.scope === PermissionScope.Labels
            ? buildProductAccessLabelRefs(labelIds, data.labels)
            : [],
        isFromCustomRole: false,
      };
    },
    [teamIdStr],
  );

  const updateRow: (data: {
    id: string;
    permission: Permission;
    scope: PermissionScope;
    labelIds: Array<string>;
    labels?: Array<ProductAccessLabelRef> | undefined;
  }) => Promise<ProductAccessRow> = useCallback(
    async (data: {
      id: string;
      permission: Permission;
      scope: PermissionScope;
      labelIds: Array<string>;
      labels?: Array<ProductAccessLabelRef> | undefined;
    }): Promise<ProductAccessRow> => {
      await ModelAPI.updateById<TeamPermission>({
        modelType: TeamPermission,
        id: new ObjectID(data.id),
        data: {
          scope: data.scope,
          labels:
            data.scope === PermissionScope.Labels
              ? serializeLabelIdsForUpdate(data.labelIds)
              : [],
        },
      });
      const labelIds: Array<string> =
        data.scope === PermissionScope.Labels ? [...data.labelIds] : [];

      return {
        id: data.id,
        permission: data.permission,
        isBlockPermission: false,
        scope: data.scope,
        labelIds: labelIds,
        labels:
          data.scope === PermissionScope.Labels
            ? buildProductAccessLabelRefs(labelIds, data.labels)
            : [],
        isFromCustomRole: false,
      };
    },
    [],
  );

  const deleteRow: (id: string) => Promise<void> = useCallback(
    async (id: string): Promise<void> => {
      await ModelAPI.deleteItem<TeamPermission>({
        modelType: TeamPermission,
        id: new ObjectID(id),
      });
    },
    [],
  );

  const mayCreate: PermissionGateResult = PermissionGate.check(
    new TeamPermission(),
    ModelAction.Create,
  );
  const mayDelete: PermissionGateResult = PermissionGate.check(
    new TeamPermission(),
    ModelAction.Delete,
  );
  const isLocked: boolean = !mayCreate.isAllowed || !mayDelete.isAllowed;
  const lockReason: string | undefined = !mayCreate.isAllowed
    ? mayCreate.disabledReason
    : mayDelete.disabledReason;

  return (
    <ProductAccessMatrix
      description={PRODUCT_ACCESS_DESCRIPTION}
      testIdPrefix={TEAM_PRODUCT_ACCESS_TEST_ID}
      loadRows={loadRows}
      createRow={createRow}
      updateRow={updateRow}
      deleteRow={deleteRow}
      supportsOwnedScope={true}
      isLocked={isLocked}
      lockReason={lockReason}
      refreshToggle={props.refreshToggle}
      onLevelChange={props.onLevelChange}
      presets={TEAM_PRODUCT_ACCESS_PRESETS}
    />
  );
};

export default TeamProductAccess;
