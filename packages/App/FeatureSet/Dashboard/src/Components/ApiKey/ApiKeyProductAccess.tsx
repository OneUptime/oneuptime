import ProductAccessMatrix from "../Permission/ProductAccessMatrix";
import {
  buildProductAccessLabelRefs,
  serializeLabelIdsForUpdate,
} from "../Permission/ProductAccessLabelSerializer";
import {
  API_KEY_STARTER_PRESETS,
  ProductAccessLabelRef,
  ProductAccessRow,
  UNIFIED_PRODUCT_ACCESS_PERMISSION_VALUES,
} from "../Permission/UnifiedProductAccess";
import { API_KEY_PRODUCT_ACCESS_DESCRIPTION } from "../Team/TeamProductAccessWords";
import ApiKeyPermission from "Common/Models/DatabaseModels/ApiKeyPermission";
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
 * AN API KEY'S PRODUCT ACCESS: EVERY PRODUCT AND AREA, ON ONE CARD (#11685).
 *
 * Brings the same unified Product Access Matrix from Teams to API Keys.
 * API keys own nothing, so Owned scope is disabled; All and Labels scopes
 * work inline per row.
 */

export const API_KEY_PRODUCT_ACCESS_TEST_ID: string = "api-key-product-access";

export interface ComponentProps {
  apiKeyId: ObjectID;
  refreshToggle?: string | undefined;
  onLevelChange?: (() => void) | undefined;
}

const ApiKeyProductAccess: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const apiKeyIdStr: string = props.apiKeyId.toString();

  const loadRows: () => Promise<Array<ProductAccessRow>> =
    useCallback(async (): Promise<Array<ProductAccessRow>> => {
      const result: ListResult<ApiKeyPermission> =
        await ModelAPI.getList<ApiKeyPermission>({
          modelType: ApiKeyPermission,
          query: {
            apiKeyId: new ObjectID(apiKeyIdStr),
            projectId: ProjectUtil.getCurrentProjectId()!,
            permission: new Includes([
              ...UNIFIED_PRODUCT_ACCESS_PERMISSION_VALUES,
            ]),
          },
          select: {
            _id: true,
            permission: true,
            isBlockPermission: true,
            labels: { _id: true, name: true, color: true },
            apiKeyCustomRoleId: true,
          },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          sort: {},
        });

      return result.data.map((row: ApiKeyPermission): ProductAccessRow => {
        const labels: Array<ProductAccessLabelRef> = (row.labels || []).map(
          (label: Label): ProductAccessLabelRef => {
            return {
              id: label.id?.toString() || "",
              name: label.name || undefined,
              color: label.color?.toString() || undefined,
            };
          },
        );
        const labelIds: Array<string> = labels
          .map((label: ProductAccessLabelRef): string => {
            return label.id;
          })
          .filter(Boolean);

        return {
          id: row.id?.toString() || "",
          permission: row.permission!,
          isBlockPermission: Boolean(row.isBlockPermission),
          labelIds: labelIds,
          labels: labels,
          scope:
            labelIds.length > 0 ? PermissionScope.Labels : PermissionScope.All,
          isFromCustomRole: Boolean(row.apiKeyCustomRoleId),
        };
      });
    }, [apiKeyIdStr]);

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
      const row: ApiKeyPermission = new ApiKeyPermission();
      row.apiKeyId = new ObjectID(apiKeyIdStr);
      row.projectId = ProjectUtil.getCurrentProjectId()!;
      row.permission = data.permission;
      row.isBlockPermission = false;

      if (data.scope === PermissionScope.Labels && data.labelIds.length > 0) {
        row.labels = data.labelIds.map((id: string): Label => {
          const label: Label = new Label();
          label.id = new ObjectID(id);
          return label;
        });
      }

      const response: { data: unknown } = await ModelAPI.create({
        model: row,
        modelType: ApiKeyPermission,
      });
      const id: string =
        (response.data as ApiKeyPermission | undefined)?.id?.toString() || "";
      const labelIds: Array<string> =
        data.scope === PermissionScope.Labels ? [...data.labelIds] : [];

      return {
        id: id,
        permission: data.permission,
        isBlockPermission: false,
        scope:
          data.scope === PermissionScope.Labels && data.labelIds.length > 0
            ? PermissionScope.Labels
            : PermissionScope.All,
        labelIds: labelIds,
        labels:
          data.scope === PermissionScope.Labels
            ? buildProductAccessLabelRefs(labelIds, data.labels)
            : [],
        isFromCustomRole: false,
      };
    },
    [apiKeyIdStr],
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
      await ModelAPI.updateById<ApiKeyPermission>({
        modelType: ApiKeyPermission,
        id: new ObjectID(data.id),
        data: {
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
        scope:
          data.scope === PermissionScope.Labels && data.labelIds.length > 0
            ? PermissionScope.Labels
            : PermissionScope.All,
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
      await ModelAPI.deleteItem<ApiKeyPermission>({
        modelType: ApiKeyPermission,
        id: new ObjectID(id),
      });
    },
    [],
  );

  const mayCreate: PermissionGateResult = PermissionGate.check(
    new ApiKeyPermission(),
    ModelAction.Create,
  );
  const mayDelete: PermissionGateResult = PermissionGate.check(
    new ApiKeyPermission(),
    ModelAction.Delete,
  );
  const isLocked: boolean = !mayCreate.isAllowed || !mayDelete.isAllowed;
  const lockReason: string | undefined = !mayCreate.isAllowed
    ? mayCreate.disabledReason
    : mayDelete.disabledReason;

  return (
    <ProductAccessMatrix
      description={API_KEY_PRODUCT_ACCESS_DESCRIPTION}
      testIdPrefix={API_KEY_PRODUCT_ACCESS_TEST_ID}
      loadRows={loadRows}
      createRow={createRow}
      updateRow={updateRow}
      deleteRow={deleteRow}
      supportsOwnedScope={false}
      isLocked={isLocked}
      lockReason={lockReason}
      refreshToggle={props.refreshToggle}
      onLevelChange={props.onLevelChange}
      presets={API_KEY_STARTER_PRESETS}
    />
  );
};

export default ApiKeyProductAccess;
