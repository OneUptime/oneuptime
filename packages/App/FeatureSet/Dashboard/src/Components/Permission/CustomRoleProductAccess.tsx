import ProductAccessMatrix from "./ProductAccessMatrix";
import {
  buildProductAccessLabelRefs,
  serializeLabelIdsForUpdate,
} from "./ProductAccessLabelSerializer";
import {
  CUSTOM_ROLE_STARTER_PRESETS,
  ProductAccessLabelRef,
  ProductAccessRow,
  UNIFIED_PRODUCT_ACCESS_PERMISSION_VALUES,
} from "./UnifiedProductAccess";
import { CUSTOM_ROLE_PRODUCT_ACCESS_DESCRIPTION } from "../Team/TeamProductAccessWords";
import CustomRolePermission from "Common/Models/DatabaseModels/CustomRolePermission";
import Label from "Common/Models/DatabaseModels/Label";
import Includes from "Common/Types/BaseDatabase/Includes";
import PermissionScope from "Common/Types/Database/AccessControl/PermissionScope";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import ObjectID from "Common/Types/ObjectID";
import Permission from "Common/Types/Permission";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import PermissionGate, {
  ModelAction,
  PermissionGateResult,
} from "Common/UI/Utils/PermissionGate";
import ProjectUtil from "Common/UI/Utils/Project";
import React, { FunctionComponent, ReactElement, useCallback } from "react";

/*
 * A CUSTOM ROLE'S PRODUCT ACCESS: EVERY PRODUCT AND AREA, ON ONE CARD (#11685).
 *
 * Brings the same unified Product Access Matrix to Enterprise Custom Roles,
 * with per-row All / Owned / Labels scoping and full respect for license
 * read-only mode (isReadOnly).
 */

export const CUSTOM_ROLE_PRODUCT_ACCESS_TEST_ID: string =
  "custom-role-product-access";

export interface ComponentProps {
  customRoleId: ObjectID;
  isReadOnly?: boolean | undefined;
  refreshToggle?: string | undefined;
  onLevelChange?: (() => void) | undefined;
}

const CustomRoleProductAccess: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const customRoleIdStr: string = props.customRoleId.toString();

  const loadRows: () => Promise<Array<ProductAccessRow>> =
    useCallback(async (): Promise<Array<ProductAccessRow>> => {
      const result: ListResult<CustomRolePermission> =
        await ModelAPI.getList<CustomRolePermission>({
          modelType: CustomRolePermission,
          query: {
            customRoleId: new ObjectID(customRoleIdStr),
            projectId: ProjectUtil.getCurrentProjectId()!,
            permission: new Includes([
              ...UNIFIED_PRODUCT_ACCESS_PERMISSION_VALUES,
            ]),
          },
          select: {
            _id: true,
            permission: true,
            scope: true,
            labels: { _id: true, name: true, color: true },
          },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          sort: {},
        });

      return result.data.map((row: CustomRolePermission): ProductAccessRow => {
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
          isBlockPermission: false,
          labelIds: labels
            .map((label: ProductAccessLabelRef): string => {
              return label.id;
            })
            .filter(Boolean),
          labels: labels,
          scope: row.scope,
          isFromCustomRole: false,
        };
      });
    }, [customRoleIdStr]);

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
      const row: CustomRolePermission = new CustomRolePermission();
      row.customRoleId = new ObjectID(customRoleIdStr);
      row.projectId = ProjectUtil.getCurrentProjectId()!;
      row.permission = data.permission;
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
        modelType: CustomRolePermission,
      });
      const id: string =
        (response.data as CustomRolePermission | undefined)?.id?.toString() ||
        "";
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
    [customRoleIdStr],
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
      await ModelAPI.updateById<CustomRolePermission>({
        modelType: CustomRolePermission,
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
      await ModelAPI.deleteItem<CustomRolePermission>({
        modelType: CustomRolePermission,
        id: new ObjectID(id),
      });
    },
    [],
  );

  const mayCreate: PermissionGateResult = PermissionGate.check(
    new CustomRolePermission(),
    ModelAction.Create,
  );
  const mayDelete: PermissionGateResult = PermissionGate.check(
    new CustomRolePermission(),
    ModelAction.Delete,
  );
  const isLocked: boolean =
    Boolean(props.isReadOnly) || !mayCreate.isAllowed || !mayDelete.isAllowed;
  const lockReason: string | undefined = props.isReadOnly
    ? undefined
    : !mayCreate.isAllowed
      ? mayCreate.disabledReason
      : mayDelete.disabledReason;

  return (
    <ProductAccessMatrix
      description={CUSTOM_ROLE_PRODUCT_ACCESS_DESCRIPTION}
      testIdPrefix={CUSTOM_ROLE_PRODUCT_ACCESS_TEST_ID}
      loadRows={loadRows}
      createRow={createRow}
      updateRow={updateRow}
      deleteRow={deleteRow}
      supportsOwnedScope={true}
      isLocked={isLocked}
      lockReason={lockReason}
      refreshToggle={props.refreshToggle}
      onLevelChange={props.onLevelChange}
      presets={CUSTOM_ROLE_STARTER_PRESETS}
    />
  );
};

export default CustomRoleProductAccess;
