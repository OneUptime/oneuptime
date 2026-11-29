import CreateBy from "../Types/Database/CreateBy";
import DeleteBy from "../Types/Database/DeleteBy";
import { OnCreate, OnDelete, OnUpdate } from "../Types/Database/Hooks";
import QueryHelper from "../Types/Database/QueryHelper";
import UpdateBy from "../Types/Database/UpdateBy";
import CustomRoleSync from "../Utils/CustomRole/CustomRoleSync";
import NameTakenBy from "../Utils/Database/NameTakenBy";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import WorkflowsOfDeletedRoles, {
  WorkflowsOfDeletedRolesPlan,
} from "../Utils/Workflow/WorkflowsOfDeletedRoles";
import ApiKeyPermissionService from "./ApiKeyPermissionService";
import DatabaseService from "./DatabaseService";
import DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import BadDataException from "../../Types/Exception/BadDataException";
import NameTakenException from "../../Types/Exception/NameTakenException";
import NotAuthorizedException from "../../Types/Exception/NotAuthorizedException";
import ObjectID from "../../Types/ObjectID";
import {
  getCustomRoleNameKey,
  getCustomRoleNameProblem,
  getCustomRoleNameTakenMessage,
  normalizeCustomRoleName,
} from "../../Types/Team/CustomRole";
import Model from "../../Models/DatabaseModels/CustomRole";
import BaseModel from "../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import DatabaseRequestType from "../Types/BaseDatabase/DatabaseRequestType";
import OwnedScopePermission from "../Types/Database/Permissions/OwnedScopePermission";

/*
 * Why someone whose Edit Team Permissions is scoped to the teams they own
 * may not change a custom role (assertNotLimitedToOwnedTeams).
 */
export const CUSTOM_ROLE_OWNED_ONLY_MESSAGE: string =
  "A custom role can be given to any team, so changing one needs Edit Team Permissions for the whole project, not only for the teams you own. You can still give the project's custom roles to the teams you own, and take them away.";

/*
 * A project's custom roles: their names, and what deleting one does.
 *
 *   - A name is given, is not a built-in role's, and is unique in the
 *     project whatever its case or spacing (Types/Team/CustomRole). It is
 *     kept trimmed, with inner runs of space made one.
 *   - Deleting a role takes, in the same DELETE, its permissions, the
 *     teams' and API keys' hold of it and every team's and key's copy of its
 *     permissions (ON DELETE CASCADE); the members of those teams have their
 *     cached permissions rebuilt right after
 *     (CustomRoleSync.refreshMembersOfTeams), and every server forgets the
 *     keys' (ApiKeyPermissionService.forgetPermissionsOfProjects).
 *   - A role that workflows run as is deleted only by a delete that says
 *     what they run as instead - Default, or another custom role - and they
 *     are switched as it goes (WorkflowsOfDeletedRoles, #9767); a delete
 *     that does not say is refused, naming them.
 *
 * What a role holds is CustomRolePermissionService's, and who it is given
 * to TeamCustomRoleService's and ApiKeyCustomRoleService's.
 */

interface TeamsOfDeletedRoles {
  projectId: ObjectID;
  teamIds: Array<ObjectID>;
}

// What onBeforeDelete hands onDeleteSuccess.
interface DeletedRolesCarryForward {
  teams: Array<TeamsOfDeletedRoles>;
  // The workflows that ran as the roles, and what they run as instead.
  workflows: WorkflowsOfDeletedRolesPlan | null;
}

export class Service extends DatabaseService<Model> {
  public constructor() {
    super(Model);
  }

  /*
   * The project a create is for: the request's, or for OneUptime and a
   * master admin, the one the record names.
   */
  private getProjectIdOfCreate(createBy: CreateBy<Model>): ObjectID | null {
    if (
      (createBy.props.isRoot || createBy.props.isMasterAdmin) &&
      createBy.data.projectId
    ) {
      return createBy.data.projectId;
    }

    return createBy.props.tenantId || createBy.data.projectId || null;
  }

  /*
   * Refuses a name that may not be the role's: none at all, a built-in
   * role's, or another role's in the project (`exceptRoleId` aside).
   */
  @CaptureSpan()
  public async assertNameCanBeUsed(data: {
    projectId: ObjectID;
    name: string | undefined;
    exceptRoleId?: ObjectID | undefined;
    // The caller's: the role that has the name is named only where they may read it.
    props: DatabaseCommonInteractionProps;
  }): Promise<void> {
    const problem: string | null = getCustomRoleNameProblem(data.name);

    if (problem) {
      throw new BadDataException(problem);
    }

    const sameName: Array<Model> = await this.findBy({
      query: {
        projectId: data.projectId,
        name: QueryHelper.findWithSameText(normalizeCustomRoleName(data.name)),
      },
      select: {
        _id: true,
        name: true,
      },
      skip: 0,
      limit: 10,
      props: {
        isRoot: true,
      },
    });

    /*
     * findWithSameText compares trimmed lower case; spacing inside the name
     * is compared here too, so "Incident  Responder" is "Incident
     * Responder".
     */
    const key: string = getCustomRoleNameKey(data.name);

    const clash: Model | undefined = sameName.find((role: Model): boolean => {
      return (
        getCustomRoleNameKey(role.name) === key &&
        (!data.exceptRoleId ||
          role.id?.toString() !== data.exceptRoleId.toString())
      );
    });

    /*
     * With the code a program tells a taken name by (#10065), and the role
     * that has it, by its id, where the caller may read it (#11397).
     */
    if (clash) {
      throw new NameTakenException(
        getCustomRoleNameTakenMessage(data.name!),
        await NameTakenBy.getHolder({
          service: this,
          record: clash,
          props: data.props,
        }),
      );
    }
  }

  /*
   * A CUSTOM ROLE IS CHANGED ONLY WITH EDIT TEAM PERMISSIONS FOR THE WHOLE
   * PROJECT. A role is given to teams of every owner, and what it holds is
   * every such team's (CustomRoleSync): Edit Team Permissions scoped to the
   * teams its holder owns changes the permissions of those teams alone - it
   * gives them roles and takes them away (TeamCustomRole, held to their
   * owners) - and never what a role holds, nor its name, nor whether it is
   * there. Asked of a role's create, rename and delete, and of every change
   * of its permissions (CustomRolePermissionService), by the operation's
   * own grants: a caller with one that is not scoped to Owned is not
   * refused here.
   */
  public assertNotLimitedToOwnedTeams(
    modelType: { new (): BaseModel },
    props: DatabaseCommonInteractionProps,
    type: DatabaseRequestType,
  ): void {
    if (OwnedScopePermission.isGrantedOnlyAsOwned(modelType, props, type)) {
      throw new NotAuthorizedException(CUSTOM_ROLE_OWNED_ONLY_MESSAGE);
    }
  }

  @CaptureSpan()
  protected override async onBeforeCreate(
    createBy: CreateBy<Model>,
  ): Promise<OnCreate<Model>> {
    this.assertNotLimitedToOwnedTeams(
      Model,
      createBy.props,
      DatabaseRequestType.Create,
    );

    const projectId: ObjectID | null = this.getProjectIdOfCreate(createBy);

    if (!projectId) {
      throw new BadDataException(
        "Project ID is required to create a custom role.",
      );
    }

    await this.assertNameCanBeUsed({
      projectId: projectId,
      name: createBy.data.name,
      props: createBy.props,
    });

    createBy.data.name = normalizeCustomRoleName(createBy.data.name);

    return { createBy, carryForward: null };
  }

  /*
   * A new role holds no permission yet: its count is OneUptime's to keep
   * (CustomRolePermissionService), whatever a create sends.
   */
  @CaptureSpan()
  protected override async onCreatePermitted(
    onCreate: OnCreate<Model>,
  ): Promise<void> {
    onCreate.createBy.data.permissionCount = 0;
  }

  @CaptureSpan()
  protected override async onBeforeUpdate(
    updateBy: UpdateBy<Model>,
  ): Promise<OnUpdate<Model>> {
    this.assertNotLimitedToOwnedTeams(
      Model,
      updateBy.props,
      DatabaseRequestType.Update,
    );

    const rawName: unknown = (updateBy.data as unknown as { name?: unknown })
      .name;

    if (rawName === undefined) {
      return { updateBy, carryForward: null };
    }

    if (rawName !== null && typeof rawName !== "string") {
      throw new BadDataException("A role's name is text.");
    }

    const roles: Array<Model> = await this.findRowsAndHoldUpdateToThem(
      updateBy,
      {
        _id: true,
        projectId: true,
      },
    );

    // Names are unique in a project: one name is never given to two roles at once.
    if (roles.length > 1) {
      throw new BadDataException(
        "Rename one role at a time: two roles can't have the same name.",
      );
    }

    for (const role of roles) {
      this.assertRoleInRequestProject(role, updateBy.props);

      await this.assertNameCanBeUsed({
        projectId: role.projectId!,
        name: (rawName as string | null) || undefined,
        exceptRoleId: role.id!,
        props: updateBy.props,
      });
    }

    updateBy.data.name = normalizeCustomRoleName(rawName as string | null);

    return { updateBy, carryForward: null };
  }

  @CaptureSpan()
  protected override async onBeforeDelete(
    deleteBy: DeleteBy<Model>,
  ): Promise<OnDelete<Model>> {
    this.assertNotLimitedToOwnedTeams(
      Model,
      deleteBy.props,
      DatabaseRequestType.Delete,
    );

    const roles: Array<Model> = await this.findRowsAndHoldDeleteToThem(
      deleteBy,
      {
        _id: true,
        projectId: true,
        name: true,
      },
    );

    /*
     * The workflows that run as these roles (#9767): what they run as
     * instead, as the delete says - or the delete is refused, naming them -
     * switched once the roles are gone (onDeleteSuccess).
     */
    const workflows: WorkflowsOfDeletedRolesPlan | null =
      await WorkflowsOfDeletedRoles.plan({
        roles: roles,
        props: deleteBy.props,
        miscDataProps: deleteBy.miscDataProps,
      });

    /*
     * The teams given these roles, read while the roles are still there:
     * their members' cached permissions are rebuilt once the roles, and
     * every team's copy of their permissions, are gone.
     */
    const teamsOfDeletedRoles: Array<TeamsOfDeletedRoles> = [];

    for (const projectId of this.getProjectIds(roles)) {
      const roleIds: Array<ObjectID> = roles
        .filter((role: Model): boolean => {
          return role.projectId?.toString() === projectId.toString();
        })
        .map((role: Model): ObjectID => {
          return role.id!;
        });

      teamsOfDeletedRoles.push({
        projectId: projectId,
        teamIds: await CustomRoleSync.getTeamIdsGivenRoles({
          projectId: projectId,
          customRoleIds: roleIds,
        }),
      });
    }

    const carryForward: DeletedRolesCarryForward = {
      teams: teamsOfDeletedRoles,
      workflows: workflows,
    };

    return { deleteBy, carryForward: carryForward };
  }

  @CaptureSpan()
  protected override async onDeleteSuccess(
    onDelete: OnDelete<Model>,
    _itemIdsBeforeDelete: Array<ObjectID>,
  ): Promise<OnDelete<Model>> {
    const carryForward: DeletedRolesCarryForward | null =
      (onDelete.carryForward as DeletedRolesCarryForward | null) || null;
    const teamsOfDeletedRoles: Array<TeamsOfDeletedRoles> =
      carryForward?.teams || [];

    // What the workflows that ran as them run as now (#9767).
    await WorkflowsOfDeletedRoles.apply({
      plan: carryForward?.workflows,
      props: onDelete.deleteBy.props,
    });

    for (const teams of teamsOfDeletedRoles) {
      await CustomRoleSync.refreshMembersOfTeams({
        projectId: teams.projectId,
        teamIds: teams.teamIds,
      });
    }

    // The keys' copies went with the roles: every server stops serving them now.
    await ApiKeyPermissionService.forgetPermissionsOfProjects(
      teamsOfDeletedRoles.map((teams: TeamsOfDeletedRoles): ObjectID => {
        return teams.projectId;
      }),
    );

    return onDelete;
  }

  private getProjectIds(roles: Array<Model>): Array<ObjectID> {
    const projectIds: Map<string, ObjectID> = new Map<string, ObjectID>();

    for (const role of roles) {
      if (role.projectId) {
        projectIds.set(role.projectId.toString(), role.projectId);
      }
    }

    return Array.from(projectIds.values());
  }

  // A role is renamed only in the project of the request.
  private assertRoleInRequestProject(
    role: Model,
    props: DatabaseCommonInteractionProps,
  ): void {
    if (props.isRoot || props.isMasterAdmin) {
      return;
    }

    if (
      !props.tenantId ||
      role.projectId?.toString() !== props.tenantId.toString()
    ) {
      throw new NotAuthorizedException(
        "Custom roles can only be changed inside the current project.",
      );
    }
  }
}

export default new Service();
