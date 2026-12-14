import CreateBy from "../Types/Database/CreateBy";
import DeleteBy from "../Types/Database/DeleteBy";
import { OnCreate, OnDelete, OnUpdate } from "../Types/Database/Hooks";
import UpdateBy from "../Types/Database/UpdateBy";
import ModelPermission from "../Types/Database/Permissions/Index";
import QueryHelper from "../Types/Database/QueryHelper";
import AccessTokenService from "./AccessTokenService";
import ProjectReferencesService from "./ProjectReferencesService";
import TeamMemberService from "./TeamMemberService";
import TeamService from "./TeamService";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import DatabaseCommonInteractionPropsUtil, {
  PermissionType,
} from "../../Types/BaseDatabase/DatabaseCommonInteractionPropsUtil";
import LIMIT_MAX from "../../Types/Database/LimitMax";
import BadDataException from "../../Types/Exception/BadDataException";
import NotAuthorizedException from "../../Types/Exception/NotAuthorizedException";
import PermissionScope from "../../Types/Database/AccessControl/PermissionScope";
import ObjectID from "../../Types/ObjectID";
import Permission, { UserPermission } from "../../Types/Permission";
import { PermissionHelper } from "../../Types/PermissionHelper";
import {
  getPermissionGrantRefusedMessage,
  getPermissionTitleForSentence,
  getRoleCopyChangeRefusedMessage,
  getTenantPermissionProblem,
  PermissionHolder,
} from "../../Types/Team/CustomRole";
import UserType from "../../Types/UserType";
import Label from "../../Models/DatabaseModels/Label";
import Team from "../../Models/DatabaseModels/Team";
import TeamMember from "../../Models/DatabaseModels/TeamMember";
import Model from "../../Models/DatabaseModels/TeamPermission";

export class Service extends ProjectReferencesService<Model> {
  public constructor() {
    super(Model);
  }

  private assertProjectMatchesTenant(
    projectId: ObjectID,
    props: DatabaseCommonInteractionProps,
  ): void {
    if (props.isRoot || props.isMasterAdmin) {
      return;
    }

    if (!props.tenantId || props.tenantId.toString() !== projectId.toString()) {
      throw new NotAuthorizedException(
        "Team permissions can only be managed inside the current project.",
      );
    }
  }

  private getLabelIds(labels: Array<Label> | undefined): Array<ObjectID> {
    return (labels || [])
      .map((label: Label) => {
        return label.id;
      })
      .filter((labelId: ObjectID | null): labelId is ObjectID => {
        return Boolean(labelId);
      });
  }

  private permissionCoversGrant(
    callerPermission: UserPermission,
    targetScope: PermissionScope | undefined,
    targetLabelIds: Array<ObjectID>,
  ): boolean {
    const callerLabelIds: Array<ObjectID> = callerPermission.labelIds || [];
    /*
     * Labels narrow a row whatever scope it is stored with, All included
     * (PermissionHelper.isLimitedToLabels): only a row they do not narrow,
     * and that owners do not narrow either, reaches the whole project.
     */
    const callerHasAllScope: boolean =
      callerPermission.scope !== PermissionScope.Owned &&
      !PermissionHelper.isLimitedToLabels(callerPermission);

    if (callerHasAllScope) {
      return true;
    }

    const targetHasLabelScope: boolean = PermissionHelper.isLimitedToLabels({
      permission: callerPermission.permission,
      labelIds: targetLabelIds,
      scope: targetScope,
    });

    if (
      !targetHasLabelScope ||
      callerPermission.scope === PermissionScope.Owned
    ) {
      return false;
    }

    const callerLabelIdStrings: Set<string> = new Set<string>(
      callerLabelIds.map((labelId: ObjectID) => {
        return labelId.toString();
      }),
    );

    return targetLabelIds.every((labelId: ObjectID) => {
      return callerLabelIdStrings.has(labelId.toString());
    });
  }

  /*
   * A ROW OF THE TEAM SOMEONE IS ADDED TO, HELD BY THE CALLER THROUGH THAT
   * SAME TEAM: the very row the newcomer is handed. A member of a team holds
   * its rows, and bringing someone into it gives them those same rows - so
   * the team's rows scoped to Owned, which no other row of the caller's
   * covers (permissionCoversGrant: an Owned row reaches what its holder
   * owns, which differs from one person to the next), are covered by the
   * caller's own copies of them. With Invite New Members scoped to Owned,
   * that is what lets the members of a team that owns itself bring others
   * into it, whatever it lets them do with what it owns.
   *
   * Only an allow row of `teamId`, the team being joined, with the same
   * permission (the caller's rows are filtered to it), scope and labels: a
   * row of any other team, or a broader one, is weighed as before.
   */
  private isRowOfJoinedTeam(
    callerPermission: UserPermission,
    target: {
      teamId?: ObjectID | undefined;
      scope?: PermissionScope | undefined;
      labelIds: Array<ObjectID>;
    },
  ): boolean {
    if (
      !target.teamId ||
      !callerPermission.teamId ||
      callerPermission.isBlockPermission ||
      callerPermission.teamId.toString().toLowerCase() !==
        target.teamId.toString().toLowerCase()
    ) {
      return false;
    }

    // An absent scope is Labels, the legacy default, on either side.
    if (
      (callerPermission.scope || PermissionScope.Labels) !==
      (target.scope || PermissionScope.Labels)
    ) {
      return false;
    }

    const labelKey: (labelIds: Array<ObjectID>) => string = (
      labelIds: Array<ObjectID>,
    ): string => {
      return labelIds
        .map((labelId: ObjectID): string => {
          return labelId.toString().toLowerCase();
        })
        .sort()
        .join(",");
    };

    return (
      labelKey(callerPermission.labelIds || []) === labelKey(target.labelIds)
    );
  }

  /*
   * ProjectOwner held for the whole project, with nothing blocking it: the
   * one grant that lets its holder hand on any permission
   * (assertCanGrantPermission).
   */
  private holdsUnblockedProjectOwner(
    callerPermissions: Array<UserPermission>,
    callerBlocks: Array<UserPermission>,
  ): boolean {
    return (
      callerPermissions.some((permission: UserPermission) => {
        return (
          permission.permission === Permission.ProjectOwner &&
          this.permissionCoversGrant(permission, PermissionScope.All, [])
        );
      }) &&
      !callerBlocks.some((permission: UserPermission) => {
        return permission.permission === Permission.ProjectOwner;
      })
    );
  }

  /*
   * ProjectAdmin held for the whole project by someone nothing blocks at
   * all: they may hand on what Project Admin already does
   * (PermissionHelper.isCoveredByProjectAdmin) - Members, a viewer, a
   * domain role - at any scope. Any block, on whatever permission, takes
   * part of that away from them, so a blocked admin is held to what they
   * hold exactly.
   */
  private holdsProjectAdminWithNothingBlocked(
    callerPermissions: Array<UserPermission>,
    callerBlocks: Array<UserPermission>,
  ): boolean {
    return (
      callerBlocks.length === 0 &&
      callerPermissions.some((permission: UserPermission) => {
        return (
          permission.permission === Permission.ProjectAdmin &&
          this.permissionCoversGrant(permission, PermissionScope.All, [])
        );
      })
    );
  }

  /*
   * A team's copy of a custom role's permission (CustomRoleSync) is the
   * role's: it is changed and removed through the role - or by taking the
   * role from the team - never on its own, or the team would no longer
   * hold what the role gives. Only OneUptime's own writes touch one.
   */
  private assertNoRoleCopies(
    rows: Array<Model>,
    props: DatabaseCommonInteractionProps,
  ): void {
    if (props.isRoot) {
      return;
    }

    const copy: Model | undefined = rows.find((row: Model): boolean => {
      return Boolean(row.teamCustomRoleId || row.customRoleId);
    });

    if (copy) {
      throw new BadDataException(
        getRoleCopyChangeRefusedMessage({
          roleName: copy.customRole?.name,
          permission: copy.permission!,
        }),
      );
    }
  }

  /*
   * A team is given only what the permission pickers offer
   * (getTenantPermissionProblem), allow or block, by everyone - a project
   * owner and a master admin too, whom the grant ceiling lets give
   * anything. The rest are OneUptime's own to give (Customer Support opens
   * a person's isDisabled and isBlocked to them), retired, or no permission
   * at all. Only OneUptime's own writes (root: the project's first teams,
   * data migrations) are trusted with what they write; the copies of a
   * custom role's rows are written without hooks (CustomRoleSync), and a
   * role holds only what a team may be given. A row already stored is still
   * deleted as any other.
   */
  private assertTeamMayBeGiven(
    permission: unknown,
    props: DatabaseCommonInteractionProps,
  ): void {
    if (props.isRoot) {
      return;
    }

    const problem: string | null = getTenantPermissionProblem({
      permission: permission,
      holder: PermissionHolder.Team,
    });

    if (problem) {
      throw new BadDataException(problem);
    }
  }

  /**
   * Whether the caller may hand on any permission at all, so no grant of
   * theirs needs weighing row by row: root, a master admin, or someone who
   * holds ProjectOwner for the whole project with nothing blocking it.
   */
  public canGrantEveryPermission(
    props: DatabaseCommonInteractionProps,
  ): boolean {
    if (props.isRoot || props.isMasterAdmin) {
      return true;
    }

    return this.holdsUnblockedProjectOwner(
      DatabaseCommonInteractionPropsUtil.getUserPermissions(
        props,
        PermissionType.Allow,
      ),
      DatabaseCommonInteractionPropsUtil.getUserPermissions(
        props,
        PermissionType.Block,
      ),
    );
  }

  /**
   * A permission editor may only delegate authority they already hold. This
   * is deliberately stricter than the table-level "may edit team
   * permissions" check: that capability grants access to the editor, not a
   * path to mint ProjectOwner (or any unrelated role) for their own team.
   */
  public assertCanGrantPermission(data: {
    permission: Permission;
    labelIds?: Array<ObjectID> | undefined;
    scope?: PermissionScope | undefined;
    props: DatabaseCommonInteractionProps;
    /*
     * The team whose row this is, when it is handed on by adding someone to
     * that team (assertCanGrantTeamPermissions): the caller's own copy of
     * the row, held through the same team, covers it (isRowOfJoinedTeam).
     * Absent for a row being created, which no copy of the caller's covers.
     */
    joinedTeamId?: ObjectID | undefined;
  }): void {
    if (data.props.isRoot || data.props.isMasterAdmin) {
      return;
    }

    const callerPermissions: Array<UserPermission> =
      DatabaseCommonInteractionPropsUtil.getUserPermissions(
        data.props,
        PermissionType.Allow,
      );
    const callerBlocks: Array<UserPermission> =
      DatabaseCommonInteractionPropsUtil.getUserPermissions(
        data.props,
        PermissionType.Block,
      );

    /*
     * ProjectOwner may hand on anything. ProjectAdmin is not a synonym for
     * every project permission: destructive and billing capabilities such as
     * DeleteProject and ManageProjectBilling are withheld from it, so an
     * admin hands on only what Project Admin already does. Everyone else
     * falls through to the exact permission and scope comparison below.
     */
    if (this.holdsUnblockedProjectOwner(callerPermissions, callerBlocks)) {
      return;
    }

    if (
      PermissionHelper.isCoveredByProjectAdmin(data.permission) &&
      this.holdsProjectAdminWithNothingBlocked(callerPermissions, callerBlocks)
    ) {
      return;
    }

    const targetLabelIds: Array<ObjectID> = data.labelIds || [];
    const canDelegate: boolean = callerPermissions
      .filter((permission: UserPermission) => {
        return permission.permission === data.permission;
      })
      .some((permission: UserPermission) => {
        return (
          this.permissionCoversGrant(permission, data.scope, targetLabelIds) ||
          this.isRowOfJoinedTeam(permission, {
            teamId: data.joinedTeamId,
            scope: data.scope,
            labelIds: targetLabelIds,
          })
        );
      });

    const matchingBlocks: Array<UserPermission> = callerBlocks.filter(
      (permission: UserPermission) => {
        return permission.permission === data.permission;
      },
    );
    // The row reaches only the records its labels name, as the server reads it.
    const targetHasLabelScope: boolean = PermissionHelper.isLimitedToLabels({
      permission: data.permission,
      labelIds: targetLabelIds,
      scope: data.scope,
    });
    const isBlocked: boolean = matchingBlocks.some(
      (permission: UserPermission) => {
        /*
         * An unrestricted/Owned grant may include resources blocked from the
         * caller. Ownership also cannot be transferred between principals.
         */
        if (
          !targetHasLabelScope ||
          permission.scope === PermissionScope.All ||
          permission.scope === PermissionScope.Owned ||
          permission.labelIds.length === 0
        ) {
          return true;
        }
        return permission.labelIds.some((blockedLabelId: ObjectID) => {
          return targetLabelIds.some((labelId: ObjectID) => {
            return labelId.toString() === blockedLabelId.toString();
          });
        });
      },
    );

    if (!canDelegate || isBlocked) {
      /*
       * The permission by its title ("Incident Member"), not its code name,
       * said of the permissions a workflow runs with when a workflow's step
       * is refused (#9695).
       */
      throw new NotAuthorizedException(
        getPermissionGrantRefusedMessage({
          permission: data.permission,
          isWorkflow: data.props.userType === UserType.Workflow,
        }),
      );
    }
  }

  /**
   * Adding a user to a team delegates every allow and block row on that team.
   * Apply the same grant ceiling used when rows are created so an inviter
   * cannot join (or invite an accomplice to) a more privileged team.
   */
  @CaptureSpan()
  public async assertCanGrantTeamPermissions(data: {
    teamId: ObjectID;
    projectId: ObjectID;
    props: DatabaseCommonInteractionProps;
  }): Promise<void> {
    if (data.props.isRoot || data.props.isMasterAdmin) {
      return;
    }

    this.assertProjectMatchesTenant(data.projectId, data.props);

    // A project owner may hand on every row: nothing to read.
    if (this.canGrantEveryPermission(data.props)) {
      return;
    }

    const permissions: Array<Model> = await this.findRowsHandedOnWithTeams({
      teamIds: [data.teamId],
      projectId: data.projectId,
    });

    for (const permission of permissions) {
      // A row the caller holds through this same team covers itself.
      this.assertCanGrantTeamRow(permission, data.props, {
        joinedTeamId: data.teamId,
      });
    }
  }

  /*
   * Every allow and block row of these teams in `projectId`: what adding
   * someone to them hands on. Read the same way for an invitation and for a
   * provider's teams, so both are weighed against the same rows.
   */
  private async findRowsHandedOnWithTeams(data: {
    teamIds: Array<ObjectID>;
    projectId: ObjectID;
  }): Promise<Array<Model>> {
    // Every row, page by page: a block past one read's LIMIT_MAX still counts.
    return await this.findAllBy({
      query: {
        teamId:
          data.teamIds.length === 1
            ? data.teamIds[0]!
            : QueryHelper.any(data.teamIds),
        projectId: data.projectId,
      },
      select: {
        teamId: true,
        permission: true,
        labels: {
          _id: true,
        },
        scope: true,
      },
      props: {
        isRoot: true,
      },
    });
  }

  /**
   * Taking someone out of a team lifts the team's blocks from them: a block
   * on one team wins over an allow on another (HeldPermissions), so what
   * their other teams allow reaches, once they are out, what the blocks took
   * away. Lifting a block is granting what it blocks, as deleting the block
   * row is (onBeforeDelete): the caller takes someone out of these teams
   * only if they could grant every block row of them, the rows of a team's
   * custom roles among them. `leaves` says the person goes of their own
   * accord, for the refusal's words. Nothing is refused to root, a master
   * admin, or someone who may hand on every permission.
   */
  @CaptureSpan()
  public async assertCanLiftTeamBlocks(data: {
    teamIds: Array<ObjectID>;
    projectId: ObjectID;
    props: DatabaseCommonInteractionProps;
    leaves?: boolean | undefined;
  }): Promise<void> {
    if (
      data.props.isRoot ||
      data.props.isMasterAdmin ||
      data.teamIds.length === 0
    ) {
      return;
    }

    this.assertProjectMatchesTenant(data.projectId, data.props);

    if (this.canGrantEveryPermission(data.props)) {
      return;
    }

    // Every block row, page by page: one past a read's LIMIT_MAX still counts.
    const blocks: Array<Model> = await this.findAllBy({
      query: {
        teamId:
          data.teamIds.length === 1
            ? data.teamIds[0]!
            : QueryHelper.any(data.teamIds),
        projectId: data.projectId,
        isBlockPermission: true,
      },
      select: {
        teamId: true,
        permission: true,
        labels: {
          _id: true,
        },
        scope: true,
        team: {
          name: true,
        },
      },
      props: {
        isRoot: true,
      },
    });

    for (const block of blocks) {
      try {
        this.assertCanGrantTeamRow(block, data.props);
      } catch (err) {
        if (!(err instanceof NotAuthorizedException)) {
          throw err;
        }

        const team: string = block.team?.name
          ? `the ${block.team.name} team`
          : "this team";
        const permission: string = getPermissionTitleForSentence(
          block.permission!,
        );

        throw new NotAuthorizedException(
          data.leaves
            ? `You cannot leave ${team}: it blocks ${permission} for its members, and lifting that block needs ${permission} at an equal or broader scope in your own access. Ask a Project Owner to remove you from the team.`
            : `You cannot remove this member from ${team}: it blocks ${permission} for them, and your own access does not include that permission at an equal or broader scope, so you cannot lift that block.`,
        );
      }
    }
  }

  /*
   * One team row against the ceiling, as assertCanGrantPermission weighs it:
   * with `joinedTeamId` when someone is being added to that team.
   */
  private assertCanGrantTeamRow(
    row: Model,
    props: DatabaseCommonInteractionProps,
    options?: { joinedTeamId?: ObjectID | undefined } | undefined,
  ): void {
    this.assertCanGrantPermission({
      permission: row.permission!,
      labelIds: this.getLabelIds(row.labels),
      scope: row.scope,
      props: props,
      joinedTeamId: options?.joinedTeamId,
    });
  }

  /**
   * Which of these teams the caller could not add someone to: the same
   * ceiling as assertCanGrantTeamPermissions, over the same rows, answered
   * for several teams at once and without stopping at the first refusal, so
   * a save that hands several teams on (the teams of an SSO provider, see
   * Utils/SsoProviderTeamGrant) can name every team it refuses.
   *
   * Only rows of `projectId` are read, so the caller resolves the teams to
   * that project first. Nothing is refused to root or a master admin.
   */
  @CaptureSpan()
  public async findTeamsCallerCannotGrant(data: {
    teamIds: Array<ObjectID>;
    projectId: ObjectID;
    props: DatabaseCommonInteractionProps;
  }): Promise<Array<ObjectID>> {
    if (data.props.isRoot || data.props.isMasterAdmin) {
      return [];
    }

    this.assertProjectMatchesTenant(data.projectId, data.props);

    if (data.teamIds.length === 0 || this.canGrantEveryPermission(data.props)) {
      return [];
    }

    const permissions: Array<Model> = await this.findRowsHandedOnWithTeams({
      teamIds: data.teamIds,
      projectId: data.projectId,
    });

    const refusedTeamIds: Set<string> = new Set<string>();

    for (const permission of permissions) {
      const teamId: string | undefined = permission.teamId
        ?.toString()
        .toLowerCase();

      if (!teamId || refusedTeamIds.has(teamId)) {
        continue;
      }

      try {
        this.assertCanGrantTeamRow(permission, data.props);
      } catch (err) {
        if (!(err instanceof NotAuthorizedException)) {
          throw err;
        }

        refusedTeamIds.add(teamId);
      }
    }

    return data.teamIds.filter((teamId: ObjectID): boolean => {
      return refusedTeamIds.has(teamId.toString().toLowerCase());
    });
  }

  @CaptureSpan()
  protected override async onBeforeCreate(
    createBy: CreateBy<Model>,
  ): Promise<OnCreate<Model>> {
    await super.onBeforeCreate(createBy);

    if (!createBy.data.teamId) {
      throw new BadDataException("Team Id is required to create permission");
    }

    if (!createBy.data.projectId) {
      throw new BadDataException("Project Id is required to create permission");
    }

    if (!createBy.data.permission) {
      throw new BadDataException("Permission is required to create permission");
    }

    this.assertProjectMatchesTenant(createBy.data.projectId, createBy.props);

    // Refused before anything is read: whatever the team, it may not hold it.
    this.assertTeamMayBeGiven(createBy.data.permission, createBy.props);

    /*
     * Resolve the team and project together. A globally valid team ID from a
     * different tenant must never be enough to attach a permission row.
     */
    const team: Team | null = await TeamService.findOneBy({
      query: {
        _id: createBy.data.teamId,
        projectId: createBy.data.projectId,
      },
      select: {
        isPermissionsEditable: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!team) {
      throw new BadDataException("Invalid Team ID");
    }

    if (!team.isPermissionsEditable) {
      throw new BadDataException(
        "You cannot create new permissions for this team because this team is not editable",
      );
    }

    this.assertCanGrantPermission({
      permission: createBy.data.permission,
      labelIds: this.getLabelIds(createBy.data.labels),
      scope: createBy.data.scope,
      props: createBy.props,
    });

    // check if this permission is already assigned to this team and if yes then throw error.

    const isBlockPermission: boolean = createBy.data.isBlockPermission || false;

    /*
     * Only the team's own rows count: a copy of a custom role's permission
     * is the role's (CustomRoleSync), and the team may hold the same
     * permission of its own beside it - kept when the role is taken away.
     */
    const existingPermission: Model | null = await this.findOneBy({
      query: {
        teamId: createBy.data.teamId,
        projectId: createBy.data.projectId,
        permission: createBy.data.permission,
        isBlockPermission: isBlockPermission,
        teamCustomRoleId: QueryHelper.isNull(),
      },
      select: {
        _id: true,
        isBlockPermission: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (existingPermission) {
      throw new BadDataException(
        "This permission is already assigned to this team.",
      );
    }

    if (createBy.data.labels && createBy.data.labels.length > 0) {
      // check if the

      const existingPermission: Model | null = await this.findOneBy({
        query: {
          teamId: createBy.data.teamId,
          projectId: createBy.data.projectId,
          permission: createBy.data.permission,
          isBlockPermission: !isBlockPermission,
          teamCustomRoleId: QueryHelper.isNull(),
        },
        select: {
          _id: true,
          isBlockPermission: true,
          labels: true,
        },
        props: {
          isRoot: true,
        },
      });

      if (existingPermission && (existingPermission.labels?.length || 0) > 0) {
        // if the permission in another block has labels, this permission cannot have labels.

        const blockName: string = existingPermission.isBlockPermission
          ? "block"
          : "allow";

        throw new BadDataException(
          `Restriction labels are already assigned to this permission in the ${blockName} permission list. To assign restriction labels to this permission, remove the restriction labels from the ${blockName} permission`,
        );
      }
    }

    return { createBy, carryForward: null };
  }

  @CaptureSpan()
  protected override async onCreateSuccess(
    onCreate: OnCreate<Model>,
    createdItem: Model,
  ): Promise<Model> {
    const createBy: CreateBy<Model> = onCreate.createBy;

    const teamMembers: Array<TeamMember> = await TeamMemberService.findBy({
      query: {
        teamId: createdItem.teamId!,
        projectId: createBy.data.projectId!,
      },
      select: {
        userId: true,
      },
      props: {
        isRoot: true,
      },
      limit: LIMIT_MAX,
      skip: 0,
    });

    const targets: Array<{ userId: ObjectID; projectId: ObjectID }> = [];

    for (const member of teamMembers) {
      if (member.userId && createBy.data.projectId) {
        targets.push({
          userId: member.userId,
          projectId: createBy.data.projectId,
        });
      }
    }

    await AccessTokenService.invalidateUserTenantAccessPermissions(targets);

    return createdItem;
  }

  @CaptureSpan()
  protected override async onBeforeUpdate(
    updateBy: UpdateBy<Model>,
  ): Promise<OnUpdate<Model>> {
    await super.onBeforeUpdate(updateBy);

    updateBy.query = await ModelPermission.checkUpdateQueryPermissions(
      Model,
      updateBy.query,
      updateBy.data,
      updateBy.props,
    );
    /*
     * The permissions the update writes, with the update held to them
     * (findRowsAndHoldUpdateToThem) - their labels and team read whole,
     * whatever relation filters the query sets.
     */
    const teamPermissions: Array<Model> =
      await this.findRowsAndHoldUpdateToThem(updateBy, {
        _id: true,
        teamId: true,
        projectId: true,
        permission: true,
        isBlockPermission: true,
        labels: {
          _id: true,
        },
        scope: true,
        team: {
          isPermissionsEditable: true,
        },
        teamCustomRoleId: true,
        customRoleId: true,
        customRole: {
          name: true,
        },
      });

    this.assertNoRoleCopies(teamPermissions, updateBy.props);

    for (const permission of teamPermissions) {
      this.assertProjectMatchesTenant(permission.projectId!, updateBy.props);

      if (!permission.team?.isPermissionsEditable) {
        throw new BadDataException(
          "Permissions for this team is not updateable. You can create a new team and add permissions to that team instead.",
        );
      }

      const rawUpdateData: {
        permission?: unknown;
        labels?: unknown;
        scope?: unknown;
      } = updateBy.data as unknown as {
        permission?: unknown;
        labels?: unknown;
        scope?: unknown;
      };
      // What the row holds once the change is written, whatever it changes.
      const requestedValue: unknown =
        rawUpdateData.permission === undefined
          ? permission.permission
          : rawUpdateData.permission;

      this.assertTeamMayBeGiven(requestedValue, updateBy.props);

      const requestedPermission: Permission =
        typeof requestedValue === "string"
          ? (requestedValue as Permission)
          : permission.permission!;
      const requestedLabels: Array<Label> =
        rawUpdateData.labels === null
          ? []
          : Array.isArray(rawUpdateData.labels)
            ? (rawUpdateData.labels as Array<Label>)
            : permission.labels || [];
      const requestedScope: PermissionScope | undefined =
        typeof rawUpdateData.scope === "string"
          ? (rawUpdateData.scope as PermissionScope)
          : permission.scope;

      // Retargeting or narrowing a deny also removes its original restriction.
      if (permission.isBlockPermission) {
        this.assertCanGrantPermission({
          permission: permission.permission!,
          labelIds: this.getLabelIds(permission.labels),
          scope: permission.scope,
          props: updateBy.props,
        });
      }

      this.assertCanGrantPermission({
        permission: requestedPermission,
        labelIds: this.getLabelIds(requestedLabels),
        scope: requestedScope,
        props: updateBy.props,
      });
    }

    if (updateBy.data.labels && updateBy.data.labels.length > 0) {
      for (const alreadySavedPermission of teamPermissions) {
        // check if the

        const isBlockPermission: boolean =
          alreadySavedPermission.isBlockPermission || false;

        const existingPermission: Model | null = await this.findOneBy({
          query: {
            teamId: alreadySavedPermission.teamId!,
            projectId: alreadySavedPermission.projectId!,
            permission: alreadySavedPermission.permission!,
            isBlockPermission: !isBlockPermission,
            teamCustomRoleId: QueryHelper.isNull(),
          },
          select: {
            _id: true,
            isBlockPermission: true,
            labels: true,
            permission: true,
          },
          props: {
            isRoot: true,
          },
        });

        if (
          existingPermission &&
          (existingPermission.labels?.length || 0) > 0
        ) {
          // if the permission in another block has labels, this permission cannot have labels.

          const blockName: string = existingPermission.isBlockPermission
            ? "block"
            : "allow";

          throw new BadDataException(
            `Restriction labels are already assigned to ${existingPermission.permission} in the ${blockName} permission list. To assign restriction labels to this permission, remove the restriction labels from the ${blockName} list.`,
          );
        }
      }
    }

    return { updateBy, carryForward: teamPermissions };
  }

  @CaptureSpan()
  protected override async onUpdateSuccess(
    onUpdate: OnUpdate<Model>,
    _updatedItemIds: ObjectID[],
  ): Promise<OnUpdate<Model>> {
    const seenTeams: Set<string> = new Set<string>();
    const targets: Array<{ userId: ObjectID; projectId: ObjectID }> = [];

    for (const permission of onUpdate.carryForward) {
      const teamKey: string = `${permission.teamId!.toString().toLowerCase()}:${permission.projectId!.toString().toLowerCase()}`;

      if (seenTeams.has(teamKey)) {
        continue;
      }

      seenTeams.add(teamKey);

      const teamMembers: Array<TeamMember> = await TeamMemberService.findBy({
        query: {
          teamId: permission.teamId!,
          projectId: permission.projectId!,
        },
        select: {
          userId: true,
          projectId: true,
        },
        props: {
          isRoot: true,
        },
        limit: LIMIT_MAX,
        skip: 0,
      });

      for (const member of teamMembers) {
        if (!member.userId) {
          throw new BadDataException("Invalid User ID");
        }

        if (!member.projectId) {
          throw new BadDataException("Invalid Project ID");
        }

        targets.push({
          userId: member.userId,
          projectId: member.projectId,
        });
      }
    }

    await AccessTokenService.invalidateUserTenantAccessPermissions(targets);

    return onUpdate;
  }

  @CaptureSpan()
  protected override async onBeforeDelete(
    deleteBy: DeleteBy<Model>,
  ): Promise<OnDelete<Model>> {
    /*
     * The permissions the delete removes - the ones the caller may delete, in
     * the delete's own window - with all their labels, and the delete held
     * to them: the write removes only rows whose authority was checked.
     */
    const teamPermissions: Array<Model> =
      await this.findRowsAndHoldDeleteToThem(deleteBy, {
        _id: true,
        teamId: true,
        projectId: true,
        permission: true,
        isBlockPermission: true,
        labels: { _id: true },
        scope: true,
        team: {
          isPermissionsEditable: true,
        },
        teamCustomRoleId: true,
        customRoleId: true,
        customRole: {
          name: true,
        },
      });

    this.assertNoRoleCopies(teamPermissions, deleteBy.props);

    for (const permission of teamPermissions) {
      this.assertProjectMatchesTenant(permission.projectId!, deleteBy.props);
      if (!permission.team?.isPermissionsEditable) {
        throw new BadDataException(
          "Permissions for this team is not deleteable. You can create a new team and add permissions to that team instead.",
        );
      }

      if (permission.isBlockPermission) {
        this.assertCanGrantPermission({
          permission: permission.permission!,
          labelIds: this.getLabelIds(permission.labels),
          scope: permission.scope,
          props: deleteBy.props,
        });
      }
    }

    let teamMembers: Array<TeamMember> = [];
    const seenTeams: Set<string> = new Set<string>();

    for (const permission of teamPermissions) {
      const teamKey: string = `${permission.teamId!.toString().toLowerCase()}:${permission.projectId!.toString().toLowerCase()}`;

      if (seenTeams.has(teamKey)) {
        continue;
      }

      seenTeams.add(teamKey);

      const members: Array<TeamMember> = await TeamMemberService.findBy({
        query: {
          teamId: permission.teamId!,
          projectId: permission.projectId!,
        },
        select: {
          userId: true,
          projectId: true,
        },
        props: {
          isRoot: true,
        },
        limit: LIMIT_MAX,
        skip: 0,
      });

      teamMembers = teamMembers.concat(members);
    }

    return { deleteBy, carryForward: teamMembers };
  }

  @CaptureSpan()
  protected override async onDeleteSuccess(
    onDelete: OnDelete<Model>,
    _itemIdsBeforeDelete: ObjectID[],
  ): Promise<OnDelete<Model>> {
    const targets: Array<{ userId: ObjectID; projectId: ObjectID }> = [];

    for (const member of onDelete.carryForward) {
      const teamMember: TeamMember = member as TeamMember;

      if (!teamMember.userId) {
        throw new BadDataException("Invalid User ID");
      }

      if (!teamMember.projectId) {
        throw new BadDataException("Invalid Project ID");
      }

      targets.push({
        userId: teamMember.userId,
        projectId: teamMember.projectId,
      });
    }

    await AccessTokenService.invalidateUserTenantAccessPermissions(targets);

    return onDelete;
  }
}
export default new Service();
