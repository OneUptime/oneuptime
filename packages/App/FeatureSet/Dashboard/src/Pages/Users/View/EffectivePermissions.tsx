import EffectivePermissionsInspector from "../../../Components/Permission/EffectivePermissionsInspector";
import {
  EffectivePermissionRowInput,
  EffectiveTeamMembership,
} from "../../../Components/Permission/EffectivePermissionsResolver";
import { ProductAccessLabelRef } from "../../../Components/Permission/UnifiedProductAccess";
import PageComponentProps from "../../PageComponentProps";
import Label from "Common/Models/DatabaseModels/Label";
import TeamMember from "Common/Models/DatabaseModels/TeamMember";
import TeamPermission from "Common/Models/DatabaseModels/TeamPermission";
import Includes from "Common/Types/BaseDatabase/Includes";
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

const UserViewEffectivePermissions: FunctionComponent<PageComponentProps> = (
  _props: PageComponentProps,
): ReactElement => {
  const modelId: ObjectID = Navigation.getLastParamAsObjectID(1);
  const userIdStr: string = modelId.toString();

  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [error, setError] = useState<string>("");
  const [memberships, setMemberships] = useState<
    Array<EffectiveTeamMembership>
  >([]);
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
      const teamMembersResult: ListResult<TeamMember> =
        await ModelAPI.getList<TeamMember>({
          modelType: TeamMember,
          query: {
            userId: new ObjectID(userIdStr),
            projectId: projectId,
          },
          select: {
            _id: true,
            teamId: true,
            hasAcceptedInvitation: true,
            team: {
              _id: true,
              name: true,
            },
          },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          sort: {},
        });

      const resolvedMemberships: Array<EffectiveTeamMembership> =
        teamMembersResult.data
          .filter((member: TeamMember): boolean => {
            return Boolean(member.teamId || member.team?.id);
          })
          .map((member: TeamMember): EffectiveTeamMembership => {
            const teamId: string =
              member.teamId?.toString() || member.team?.id?.toString() || "";

            return {
              teamId: teamId,
              teamName: member.team?.name || teamId,
              hasAcceptedInvitation: Boolean(member.hasAcceptedInvitation),
            };
          });

      setMemberships(resolvedMemberships);

      const acceptedTeamIds: Array<ObjectID> = resolvedMemberships
        .filter((item: EffectiveTeamMembership): boolean => {
          return item.hasAcceptedInvitation;
        })
        .map((item: EffectiveTeamMembership): ObjectID => {
          return new ObjectID(item.teamId);
        });

      if (acceptedTeamIds.length === 0) {
        setPermissionRows([]);
        return;
      }

      const teamNameById: Map<string, string> = new Map<string, string>(
        resolvedMemberships.map(
          (item: EffectiveTeamMembership): [string, string] => {
            return [item.teamId, item.teamName];
          },
        ),
      );

      const permissionsResult: ListResult<TeamPermission> =
        await ModelAPI.getList<TeamPermission>({
          modelType: TeamPermission,
          query: {
            projectId: projectId,
            teamId: new Includes(acceptedTeamIds),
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
          const teamId: string =
            row.teamId?.toString() || row.team?.id?.toString() || "";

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
            teamId: teamId,
            teamName: row.team?.name || teamNameById.get(teamId) || teamId,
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
  }, [userIdStr]);

  useEffect(() => {
    void load();
  }, [load]);

  return (
    <EffectivePermissionsInspector
      mode="user"
      isLoading={isLoading}
      error={error || undefined}
      onRefresh={() => {
        void load();
      }}
      memberships={memberships}
      permissionRows={permissionRows}
    />
  );
};

export default UserViewEffectivePermissions;
