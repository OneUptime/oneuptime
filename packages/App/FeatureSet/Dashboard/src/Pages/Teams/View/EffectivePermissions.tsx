import EffectivePermissionsInspector from "../../../Components/Permission/EffectivePermissionsInspector";
import { EffectivePermissionRowInput } from "../../../Components/Permission/EffectivePermissionsResolver";
import { ProductAccessLabelRef } from "../../../Components/Permission/UnifiedProductAccess";
import PageComponentProps from "../../PageComponentProps";
import Label from "Common/Models/DatabaseModels/Label";
import TeamPermission from "Common/Models/DatabaseModels/TeamPermission";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import Exception from "Common/Types/Exception/Exception";
import ObjectID from "Common/Types/ObjectID";
import API from "Common/UI/Utils/API/API";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import Navigation from "Common/UI/Utils/Navigation";
import ProjectUtil from "Common/UI/Utils/Project";
import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useState,
} from "react";

const TeamViewEffectivePermissions: FunctionComponent<PageComponentProps> = (
  _props: PageComponentProps,
): ReactElement => {
  const modelId: ObjectID = Navigation.getLastParamAsObjectID(1);
  const teamIdStr: string = modelId.toString();

  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [error, setError] = useState<string>("");
  const [permissionRows, setPermissionRows] = useState<
    Array<EffectivePermissionRowInput>
  >([]);

  const load: () => Promise<void> = useCallback(async (): Promise<void> => {
    const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

    if (!projectId) {
      setIsLoading(false);
      return;
    }

    setIsLoading(true);
    setError("");

    try {
      const permissionsResult: ListResult<TeamPermission> =
        await ModelAPI.getList<TeamPermission>({
          modelType: TeamPermission,
          query: {
            projectId: projectId,
            teamId: new ObjectID(teamIdStr),
          },
          select: {
            _id: true,
            permission: true,
            isBlockPermission: true,
            scope: true,
            teamId: true,
            team: {
              _id: true,
              name: true,
            },
            labels: {
              _id: true,
              name: true,
              color: true,
            },
            customRoleId: true,
            customRole: {
              _id: true,
              name: true,
            },
          },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          sort: {},
        });

      const rows: Array<EffectivePermissionRowInput> = permissionsResult.data
        .filter((row: TeamPermission): boolean => {
          return Boolean(row.permission);
        })
        .map((row: TeamPermission): EffectivePermissionRowInput => {
          return {
            id: row.id?.toString() || "",
            permission: row.permission!,
            isBlockPermission: Boolean(row.isBlockPermission),
            scope: row.scope,
            labels: (row.labels || []).map(
              (label: Label): ProductAccessLabelRef => {
                return {
                  id: label.id?.toString() || "",
                  name: label.name || undefined,
                  color: label.color?.toString() || undefined,
                };
              },
            ),
            teamId: teamIdStr,
            teamName: row.team?.name || teamIdStr,
            customRoleId:
              row.customRoleId?.toString() ||
              row.customRole?.id?.toString() ||
              undefined,
            customRoleName: row.customRole?.name || undefined,
          };
        });

      setPermissionRows(rows);
    } catch (err: unknown) {
      setError(API.getFriendlyMessage(err as Exception));
    } finally {
      setIsLoading(false);
    }
  }, [teamIdStr]);

  useEffect(() => {
    void load();
  }, [load]);

  return (
    <EffectivePermissionsInspector
      mode="team"
      isLoading={isLoading}
      error={error || undefined}
      onRefresh={() => {
        void load();
      }}
      permissionRows={permissionRows}
    />
  );
};

export default TeamViewEffectivePermissions;
