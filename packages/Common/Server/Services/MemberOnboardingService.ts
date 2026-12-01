import ProjectService from "./ProjectService";
import ProjectUserPreferenceService from "./ProjectUserPreferenceService";
import TeamMemberService from "./TeamMemberService";
import CallerPermission from "../Utils/Permission/CallerPermission";
import Project from "../../Models/DatabaseModels/Project";
import TeamMember from "../../Models/DatabaseModels/TeamMember";
import DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import SortOrder from "../../Types/BaseDatabase/SortOrder";
import OneUptimeDate from "../../Types/Date";
import BadDataException from "../../Types/Exception/BadDataException";
import NotAuthorizedException from "../../Types/Exception/NotAuthorizedException";
import NotFoundException from "../../Types/Exception/NotFoundException";
import {
  MEMBER_ONBOARDING_EDIT_PERMISSIONS,
  MemberOnboardingAnswer,
  MemberOnboardingConfig,
  MemberOnboardingStepMode,
  MemberOnboardingUserState,
  applyMemberOnboardingConfigUpdate,
  getEffectivePhoneStepMode,
  parseMemberOnboardingConfig,
  shouldAutoOpenMemberOnboarding,
  toMemberOnboardingConfigJSON,
} from "../../Types/MemberOnboarding/MemberOnboarding";
import ObjectID from "../../Types/ObjectID";

/*
 * GUIDED MEMBER ONBOARDING ON THE SERVER (issue #11797).
 *
 * Reads and updates a project's member onboarding configuration
 * (Project.memberOnboardingConfig) and each member's own completion / deferral
 * timestamps (ProjectUserPreference.memberOnboardingState).
 */

export interface MemberOnboardingCaller {
  projectId: ObjectID;
  userId: ObjectID;
  props: DatabaseCommonInteractionProps;
}

interface ProjectOnboardingRow {
  rawConfig: unknown;
  config: MemberOnboardingConfig;
  isRequirePhoneForOnCallOn: boolean;
  createdByUserId: string | null;
}

export class MemberOnboardingServiceClass {
  public canEditConfig(props: DatabaseCommonInteractionProps): boolean {
    if (props.isMasterAdmin) {
      return true;
    }

    return CallerPermission.holdsAnyOf(props, [
      ...MEMBER_ONBOARDING_EDIT_PERMISSIONS,
    ]);
  }

  public async getAnswer(
    caller: MemberOnboardingCaller,
  ): Promise<MemberOnboardingAnswer> {
    const [row, userState]: [ProjectOnboardingRow, MemberOnboardingUserState] =
      await Promise.all([
        this.readProject(caller.projectId),
        ProjectUserPreferenceService.getMemberOnboardingState({
          projectId: caller.projectId,
          userId: caller.userId,
        }),
      ]);

    const effectivePhoneStepMode: MemberOnboardingStepMode =
      getEffectivePhoneStepMode({
        rawConfig: row.rawConfig,
        config: row.config,
        isRequirePhoneForOnCallOn: row.isRequirePhoneForOnCallOn,
      });

    const isProjectCreator: boolean =
      Boolean(row.createdByUserId) &&
      row.createdByUserId === caller.userId.toString();

    let memberJoinedAt: Date | null = null;

    if (
      row.config.openForNewMembersOnJoin &&
      !isProjectCreator &&
      !userState.completedAt &&
      !userState.deferredAt
    ) {
      memberJoinedAt = await this.readMemberJoinedAt({
        projectId: caller.projectId,
        userId: caller.userId,
      });
    }

    const shouldAutoOpen: boolean = shouldAutoOpenMemberOnboarding({
      config: row.config,
      effectivePhoneStepMode: effectivePhoneStepMode,
      userState: userState,
      isProjectCreator: isProjectCreator,
      memberJoinedAt: memberJoinedAt,
    });

    return {
      config: row.config,
      effectivePhoneStepMode: effectivePhoneStepMode,
      isRequirePhoneForOnCallOn: row.isRequirePhoneForOnCallOn,
      userState: userState,
      shouldAutoOpen: shouldAutoOpen,
      canEditConfig: this.canEditConfig(caller.props),
    };
  }

  public async updateConfig(
    caller: MemberOnboardingCaller,
    body: unknown,
  ): Promise<MemberOnboardingConfig> {
    if (!this.canEditConfig(caller.props)) {
      throw new NotAuthorizedException(
        "Only a Project Owner, Project Admin, or someone with Edit Project permission can change member onboarding settings.",
      );
    }

    const row: ProjectOnboardingRow = await this.readProject(caller.projectId);
    const updated: { config: MemberOnboardingConfig } | { error: string } =
      applyMemberOnboardingConfigUpdate({
        current: row.config,
        body: body,
        now: OneUptimeDate.getCurrentDate(),
      });

    if ("error" in updated) {
      throw new BadDataException(updated.error);
    }

    await this.writeConfig(caller.projectId, updated.config);

    return updated.config;
  }

  public async markCompleted(caller: MemberOnboardingCaller): Promise<void> {
    const current: MemberOnboardingUserState =
      await ProjectUserPreferenceService.getMemberOnboardingState({
        projectId: caller.projectId,
        userId: caller.userId,
      });

    await ProjectUserPreferenceService.setMemberOnboardingState({
      projectId: caller.projectId,
      userId: caller.userId,
      state: {
        ...current,
        completedAt: OneUptimeDate.getCurrentDate().toISOString(),
      },
    });
  }

  public async markDeferred(caller: MemberOnboardingCaller): Promise<void> {
    const current: MemberOnboardingUserState =
      await ProjectUserPreferenceService.getMemberOnboardingState({
        projectId: caller.projectId,
        userId: caller.userId,
      });

    await ProjectUserPreferenceService.setMemberOnboardingState({
      projectId: caller.projectId,
      userId: caller.userId,
      state: {
        ...current,
        deferredAt: OneUptimeDate.getCurrentDate().toISOString(),
      },
    });
  }

  private async readProject(
    projectId: ObjectID,
  ): Promise<ProjectOnboardingRow> {
    const project: Project | null = await ProjectService.findOneById({
      id: projectId,
      select: {
        memberOnboardingConfig: true,
        requirePhoneMethodForOnCall: true,
        createdByUserId: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!project) {
      throw new NotFoundException("Project not found.");
    }

    return {
      rawConfig: project.memberOnboardingConfig,
      config: parseMemberOnboardingConfig(project.memberOnboardingConfig),
      isRequirePhoneForOnCallOn: project.requirePhoneMethodForOnCall === true,
      createdByUserId: project.createdByUserId?.toString() || null,
    };
  }

  private async readMemberJoinedAt(data: {
    projectId: ObjectID;
    userId: ObjectID;
  }): Promise<Date | null> {
    const memberships: Array<TeamMember> = await TeamMemberService.findBy({
      query: {
        projectId: data.projectId,
        userId: data.userId,
        hasAcceptedInvitation: true,
      },
      select: {
        invitationAcceptedAt: true,
        createdAt: true,
      },
      sort: {
        createdAt: SortOrder.Ascending,
      },
      limit: 1,
      skip: 0,
      props: {
        isRoot: true,
      },
    });

    const first: TeamMember | undefined = memberships[0];

    if (!first) {
      return null;
    }

    return first.invitationAcceptedAt || first.createdAt || null;
  }

  private async writeConfig(
    projectId: ObjectID,
    config: MemberOnboardingConfig,
  ): Promise<void> {
    await ProjectService.getRepository().manager.query(
      `UPDATE "Project" SET "memberOnboardingConfig" = $1 WHERE "_id" = $2`,
      [
        JSON.stringify(toMemberOnboardingConfigJSON(config)),
        projectId.toString(),
      ],
    );
  }
}

export default new MemberOnboardingServiceClass();
