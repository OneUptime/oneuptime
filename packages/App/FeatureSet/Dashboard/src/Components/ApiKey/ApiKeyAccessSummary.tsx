import ApiKeyCustomRole from "Common/Models/DatabaseModels/ApiKeyCustomRole";
import ApiKeyPermission from "Common/Models/DatabaseModels/ApiKeyPermission";
import Includes from "Common/Types/BaseDatabase/Includes";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import ObjectID from "Common/Types/ObjectID";
import Permission from "Common/Types/Permission";
import Pill, { PillSize } from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import InlineValueSkeleton from "Common/UI/Components/Skeleton/InlineValueSkeleton";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import {
  PluralTemplate,
  Translator,
  translationKey,
} from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import {
  CUSTOM_ROLES_REQUIRED_PLAN,
  isEnterpriseFeatureEligible,
} from "../../Enterprise/EnterpriseEligibility";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * Batched Access / Scopes summary for API Keys list (#12003).
 *
 * Loads ApiKeyPermission (and ApiKeyCustomRole when eligible) in one batched
 * query per table page rather than N+1 queries per key, then summarizes each
 * key's assigned built-in roles, custom roles, standalone permission count, or
 * amber "No permissions" warning.
 */

export interface ApiKeyAccessSummaryData {
  builtInRoles: Array<string>;
  customRoles: Array<string>;
  otherPermissionCount: number;
  totalPermissionCount: number;
}

const BUILT_IN_ROLE_LABELS: Readonly<Partial<Record<Permission, string>>> = {
  [Permission.ProjectOwner]: translationKey("Project Owner"),
  [Permission.ProjectAdmin]: translationKey("Project Admin"),
  [Permission.ProjectMember]: translationKey("Project Member"),
  [Permission.Viewer]: translationKey("Viewer"),
};

export const API_KEY_ACCESS_COPY: Readonly<{
  noPermissions: string;
  extraCount: string;
}> = {
  noPermissions: translationKey("No permissions"),
  extraCount: translationKey("+{{count}} more"),
};

export const API_KEY_ACCESS_PERMISSION_COUNT: PluralTemplate = {
  one: "{{count}} permission",
  other: "{{count}} permissions",
};

export const summarizeApiKeyAccess: (data: {
  permissions: ReadonlyArray<Permission>;
  customRoleNames: ReadonlyArray<string>;
}) => ApiKeyAccessSummaryData = (data: {
  permissions: ReadonlyArray<Permission>;
  customRoleNames: ReadonlyArray<string>;
}): ApiKeyAccessSummaryData => {
  const builtInRoleSet: Set<string> = new Set<string>();
  let otherPermissionCount: number = 0;

  for (const permission of data.permissions) {
    const roleLabel: string | undefined = BUILT_IN_ROLE_LABELS[permission];

    if (roleLabel) {
      builtInRoleSet.add(roleLabel);
    } else {
      otherPermissionCount += 1;
    }
  }

  const customRoles: Array<string> = Array.from(
    new Set(
      data.customRoleNames
        .map((name: string): string => {
          return name.trim();
        })
        .filter((name: string): boolean => {
          return Boolean(name);
        }),
    ),
  );

  return {
    builtInRoles: Array.from(builtInRoleSet),
    customRoles: customRoles,
    otherPermissionCount: otherPermissionCount,
    totalPermissionCount: data.permissions.length,
  };
};

export const loadApiKeyAccessSummaries: (data: {
  projectId: ObjectID;
  apiKeyIds: Array<string>;
}) => Promise<Map<string, ApiKeyAccessSummaryData>> = async (data: {
  projectId: ObjectID;
  apiKeyIds: Array<string>;
}): Promise<Map<string, ApiKeyAccessSummaryData>> => {
  const result: Map<string, ApiKeyAccessSummaryData> = new Map();

  if (data.apiKeyIds.length === 0) {
    return result;
  }

  const permissionsByKey: Map<string, Array<Permission>> = new Map();
  const customRoleNamesByKey: Map<string, Array<string>> = new Map();

  for (const id of data.apiKeyIds) {
    permissionsByKey.set(id, []);
    customRoleNamesByKey.set(id, []);
  }

  const canReadCustomRoles: boolean = isEnterpriseFeatureEligible(
    CUSTOM_ROLES_REQUIRED_PLAN,
  );

  const [permissionsResult, customRolesResult]: [
    ListResult<ApiKeyPermission> | null,
    ListResult<ApiKeyCustomRole> | null,
  ] = await Promise.all([
    ModelAPI.getList<ApiKeyPermission>({
      modelType: ApiKeyPermission,
      query: {
        projectId: data.projectId,
        apiKeyId: new Includes(data.apiKeyIds),
        isBlockPermission: false,
      },
      select: {
        _id: true,
        apiKeyId: true,
        permission: true,
        customRoleId: true,
      },
      limit: LIMIT_PER_PROJECT,
      skip: 0,
      sort: {},
    }).catch((): null => {
      return null;
    }),
    canReadCustomRoles
      ? ModelAPI.getList<ApiKeyCustomRole>({
          modelType: ApiKeyCustomRole,
          query: {
            projectId: data.projectId,
            apiKeyId: new Includes(data.apiKeyIds),
          },
          select: {
            _id: true,
            apiKeyId: true,
            customRole: {
              name: true,
            },
          },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          sort: {},
        }).catch((): null => {
          return null;
        })
      : Promise.resolve(null),
  ]);

  if (permissionsResult) {
    for (const row of permissionsResult.data) {
      const keyId: string | undefined = row.apiKeyId?.toString();

      if (!keyId || !row.permission || row.customRoleId) {
        continue;
      }

      const list: Array<Permission> | undefined = permissionsByKey.get(keyId);

      if (list) {
        list.push(row.permission);
      }
    }
  }

  if (customRolesResult) {
    for (const row of customRolesResult.data) {
      const keyId: string | undefined = row.apiKeyId?.toString();
      const roleName: string | undefined = row.customRole?.name?.toString();

      if (!keyId || !roleName) {
        continue;
      }

      const list: Array<string> | undefined = customRoleNamesByKey.get(keyId);

      if (list) {
        list.push(roleName);
      }
    }
  }

  for (const id of data.apiKeyIds) {
    result.set(
      id,
      summarizeApiKeyAccess({
        permissions: permissionsByKey.get(id) || [],
        customRoleNames: customRoleNamesByKey.get(id) || [],
      }),
    );
  }

  return result;
};

export interface ApiKeyAccessCellProps {
  summary: ApiKeyAccessSummaryData | undefined;
  isLoading: boolean;
}

export const ApiKeyAccessCell: FunctionComponent<ApiKeyAccessCellProps> = (
  props: ApiKeyAccessCellProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  if (props.isLoading && !props.summary) {
    return <InlineValueSkeleton widthClassName="w-24" />;
  }

  const summary: ApiKeyAccessSummaryData | undefined = props.summary;

  if (
    !summary ||
    (summary.builtInRoles.length === 0 &&
      summary.customRoles.length === 0 &&
      summary.otherPermissionCount === 0)
  ) {
    return (
      <Pill
        text={API_KEY_ACCESS_COPY.noPermissions}
        tone={PillTone.Warning}
        size={PillSize.Small}
        dataTestId="api-key-access-none"
      />
    );
  }

  const roleEntries: Array<{ label: string; isUserContent: boolean }> = [
    ...summary.builtInRoles.map((label: string) => {
      return { label, isUserContent: false };
    }),
    ...summary.customRoles.map((label: string) => {
      return { label, isUserContent: true };
    }),
  ];

  if (roleEntries.length === 0) {
    return (
      <Pill
        text={translator.translatePlural(
          API_KEY_ACCESS_PERMISSION_COUNT,
          summary.otherPermissionCount,
        )}
        isUserContent={true}
        tone={PillTone.Neutral}
        isDotHidden={true}
        size={PillSize.Small}
        dataTestId="api-key-access-permissions"
      />
    );
  }

  const primaryRole: { label: string; isUserContent: boolean } =
    roleEntries[0]!;
  const extraRoleCount: number = roleEntries.length - 1;

  return (
    <div
      className="flex flex-wrap items-center gap-1.5"
      data-testid="api-key-access-cell"
    >
      <Pill
        text={primaryRole.label}
        isUserContent={primaryRole.isUserContent}
        tone={PillTone.Info}
        isDotHidden={true}
        size={PillSize.Small}
        dataTestId="api-key-access-role"
      />
      {extraRoleCount > 0 ? (
        <Pill
          text={translator.translateTemplate(API_KEY_ACCESS_COPY.extraCount, {
            count: translator.formatNumber(extraRoleCount),
          })}
          isUserContent={true}
          tone={PillTone.Neutral}
          isDotHidden={true}
          size={PillSize.Small}
          dataTestId="api-key-access-extra-roles"
        />
      ) : (
        <></>
      )}
      {summary.otherPermissionCount > 0 ? (
        <Pill
          text={translator.translatePlural(
            API_KEY_ACCESS_PERMISSION_COUNT,
            summary.otherPermissionCount,
          )}
          isUserContent={true}
          tone={PillTone.Neutral}
          isDotHidden={true}
          size={PillSize.Small}
          dataTestId="api-key-access-extra-permissions"
        />
      ) : (
        <></>
      )}
    </div>
  );
};

export default ApiKeyAccessCell;
