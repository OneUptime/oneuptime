import { beforeEach, describe, expect, jest, test } from "@jest/globals";
import { Mock, SpyInstance } from "jest-mock";
import MemberOnboardingService, {
  MemberOnboardingCaller,
} from "../../../Server/Services/MemberOnboardingService";
import ProjectService from "../../../Server/Services/ProjectService";
import ProjectUserPreferenceService from "../../../Server/Services/ProjectUserPreferenceService";
import TeamMemberService from "../../../Server/Services/TeamMemberService";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import BadDataException from "../../../Types/Exception/BadDataException";
import NotAuthorizedException from "../../../Types/Exception/NotAuthorizedException";
import {
  MemberOnboardingAnswer,
  MemberOnboardingConfig,
  MemberOnboardingStepMode,
} from "../../../Types/MemberOnboarding/MemberOnboarding";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";

describe("MemberOnboardingService", () => {
  const PROJECT_ID: ObjectID = new ObjectID(
    "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
  );
  const CREATOR_ID: ObjectID = new ObjectID(
    "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb",
  );
  const MEMBER_ID: ObjectID = new ObjectID(
    "cccccccc-cccc-4ccc-8ccc-cccccccccccc",
  );

  function propsWithPermissions(
    permissions: Array<Permission>,
    isMasterAdmin: boolean = false,
  ): DatabaseCommonInteractionProps {
    return {
      tenantId: PROJECT_ID,
      userId: MEMBER_ID,
      isMasterAdmin: isMasterAdmin,
      userTenantAccessPermission: {
        [PROJECT_ID.toString()]: {
          projectId: PROJECT_ID,
          permissions: permissions.map((permission: Permission) => {
            return {
              permission: permission,
              labelIds: [],
              _type: "UserPermission",
            };
          }),
          _type: "UserTenantAccessPermission",
        },
      },
    } as unknown as DatabaseCommonInteractionProps;
  }

  function makeCaller(
    userId: ObjectID,
    permissions: Array<Permission>,
  ): MemberOnboardingCaller {
    return {
      projectId: PROJECT_ID,
      userId: userId,
      props: propsWithPermissions(permissions),
    };
  }

  beforeEach(() => {
    jest.restoreAllMocks();
  });

  test("canEditConfig allows ProjectOwner, ProjectAdmin, EditProject, and MasterAdmin only", () => {
    expect(
      MemberOnboardingService.canEditConfig(
        propsWithPermissions([Permission.ProjectOwner]),
      ),
    ).toBe(true);
    expect(
      MemberOnboardingService.canEditConfig(
        propsWithPermissions([Permission.ProjectAdmin]),
      ),
    ).toBe(true);
    expect(
      MemberOnboardingService.canEditConfig(
        propsWithPermissions([Permission.EditProject]),
      ),
    ).toBe(true);
    expect(
      MemberOnboardingService.canEditConfig(propsWithPermissions([], true)),
    ).toBe(true);
    expect(
      MemberOnboardingService.canEditConfig(
        propsWithPermissions([Permission.ProjectMember]),
      ),
    ).toBe(false);
    expect(
      MemberOnboardingService.canEditConfig(propsWithPermissions([])),
    ).toBe(false);
  });

  test("getAnswer computes shouldAutoOpen for a new member joining after enabledAt", async () => {
    jest.spyOn(ProjectService, "findOneById").mockResolvedValue({
      id: PROJECT_ID,
      createdByUserId: CREATOR_ID,
      requirePhoneMethodForOnCall: true,
      memberOnboardingConfig: {
        openForNewMembersOnJoin: true,
        enabledAt: "2026-12-01T00:00:00.000Z",
      },
    } as never);

    jest
      .spyOn(ProjectUserPreferenceService, "getMemberOnboardingState")
      .mockResolvedValue({
        completedAt: null,
        deferredAt: null,
      });

    jest.spyOn(TeamMemberService, "findBy").mockResolvedValue([
      {
        createdAt: new Date("2026-12-01T10:00:00.000Z"),
        invitationAcceptedAt: new Date("2026-12-01T10:05:00.000Z"),
      },
    ] as never);

    const answer: MemberOnboardingAnswer =
      await MemberOnboardingService.getAnswer(
        makeCaller(MEMBER_ID, [Permission.ProjectMember]),
      );

    expect(answer.shouldAutoOpen).toBe(true);
    expect(answer.effectivePhoneStepMode).toBe(
      MemberOnboardingStepMode.Required,
    );
    expect(answer.isRequirePhoneForOnCallOn).toBe(true);
    expect(answer.canEditConfig).toBe(false);
  });

  test("getAnswer sets shouldAutoOpen to false for the project creator", async () => {
    jest.spyOn(ProjectService, "findOneById").mockResolvedValue({
      id: PROJECT_ID,
      createdByUserId: CREATOR_ID,
      requirePhoneMethodForOnCall: false,
      memberOnboardingConfig: {
        openForNewMembersOnJoin: true,
        enabledAt: "2026-12-01T00:00:00.000Z",
      },
    } as never);

    jest
      .spyOn(ProjectUserPreferenceService, "getMemberOnboardingState")
      .mockResolvedValue({
        completedAt: null,
        deferredAt: null,
      });

    const findBySpy: SpyInstance<typeof TeamMemberService.findBy> = jest.spyOn(
      TeamMemberService,
      "findBy",
    );

    const answer: MemberOnboardingAnswer =
      await MemberOnboardingService.getAnswer(
        makeCaller(CREATOR_ID, [Permission.ProjectOwner]),
      );

    expect(answer.shouldAutoOpen).toBe(false);
    expect(answer.canEditConfig).toBe(true);
    expect(findBySpy).not.toHaveBeenCalled();
  });

  test("updateConfig refuses callers without edit permission", async () => {
    await expect(
      MemberOnboardingService.updateConfig(
        makeCaller(MEMBER_ID, [Permission.ProjectMember]),
        { openForNewMembersOnJoin: true },
      ),
    ).rejects.toThrow(NotAuthorizedException);
  });

  test("updateConfig validates input and persists sanitized config", async () => {
    jest.spyOn(ProjectService, "findOneById").mockResolvedValue({
      id: PROJECT_ID,
      memberOnboardingConfig: null,
    } as never);

    const querySpy: Mock<(...args: Array<unknown>) => Promise<unknown>> = jest
      .fn<(...args: Array<unknown>) => Promise<unknown>>()
      .mockResolvedValue(undefined);
    jest.spyOn(ProjectService, "getRepository").mockReturnValue({
      manager: {
        query: querySpy,
      },
    } as never);

    await expect(
      MemberOnboardingService.updateConfig(
        makeCaller(MEMBER_ID, [Permission.ProjectAdmin]),
        {
          customInstructionsMarkdown: "<script>alert(1)</script>",
        },
      ),
    ).rejects.toThrow(BadDataException);

    const saved: MemberOnboardingConfig =
      await MemberOnboardingService.updateConfig(
        makeCaller(MEMBER_ID, [Permission.ProjectAdmin]),
        {
          openForNewMembersOnJoin: true,
          phoneStepMode: MemberOnboardingStepMode.Required,
          customInstructionsTitle: "On-Call Guide",
          customInstructionsMarkdown:
            "Read [Handbook](https://wiki.example.com)",
          customInstructionsStepMode: MemberOnboardingStepMode.Optional,
        },
      );

    expect(saved.openForNewMembersOnJoin).toBe(true);
    expect(saved.enabledAt).not.toBeNull();
    expect(saved.phoneStepMode).toBe(MemberOnboardingStepMode.Required);
    expect(saved.customInstructionsTitle).toBe("On-Call Guide");
    expect(querySpy).toHaveBeenCalledTimes(1);
    expect(String(querySpy.mock.calls[0]![0])).toContain(
      `UPDATE "Project" SET "memberOnboardingConfig" = $1 WHERE "_id" = $2`,
    );
  });

  test("markCompleted and markDeferred persist timestamps via ProjectUserPreferenceService", async () => {
    jest
      .spyOn(ProjectUserPreferenceService, "getMemberOnboardingState")
      .mockResolvedValue({
        completedAt: null,
        deferredAt: null,
      });

    const setSpy: SpyInstance<
      typeof ProjectUserPreferenceService.setMemberOnboardingState
    > = jest
      .spyOn(ProjectUserPreferenceService, "setMemberOnboardingState")
      .mockResolvedValue(undefined as never);

    await MemberOnboardingService.markCompleted(
      makeCaller(MEMBER_ID, [Permission.ProjectMember]),
    );

    expect(setSpy).toHaveBeenCalledWith({
      projectId: PROJECT_ID,
      userId: MEMBER_ID,
      state: {
        completedAt: expect.any(String),
        deferredAt: null,
      },
    });

    await MemberOnboardingService.markDeferred(
      makeCaller(MEMBER_ID, [Permission.ProjectMember]),
    );

    expect(setSpy).toHaveBeenCalledWith({
      projectId: PROJECT_ID,
      userId: MEMBER_ID,
      state: {
        completedAt: null,
        deferredAt: expect.any(String),
      },
    });
  });
});
