import { describe, expect, test } from "@jest/globals";
import {
  MemberOnboardingProgressSummary,
  MemberOnboardingStepPlan,
  areAllConfiguredWorkspacesConnected,
  buildMemberOnboardingSteps,
} from "../../../../App/FeatureSet/Dashboard/src/Components/GuidedSetup/MemberOnboarding/MemberOnboardingSetup";
import { MemberWorkspaceConnection } from "../../../../App/FeatureSet/Dashboard/src/Components/GuidedSetup/MemberOnboarding/MemberOnboardingApi";
import {
  MemberOnboardingConfig,
  MemberOnboardingStepKey,
  MemberOnboardingStepMode,
  getDefaultMemberOnboardingConfig,
} from "../../../Types/MemberOnboarding/MemberOnboarding";
import { OnCallTestPageStatus } from "../../../Types/OnCallDutyPolicy/OnCallTestPage";
import WorkspaceType from "../../../Types/Workspace/WorkspaceType";

describe("buildMemberOnboardingSteps", () => {
  const slackConnected: MemberWorkspaceConnection = {
    workspaceType: WorkspaceType.Slack,
    isProjectConnected: true,
    isUserConnected: false,
    workspaceName: "Acme Corp",
    isAppConfigured: true,
  };

  const teamsConnected: MemberWorkspaceConnection = {
    workspaceType: WorkspaceType.MicrosoftTeams,
    isProjectConnected: true,
    isUserConnected: true,
    workspaceName: "Acme 365",
    isAppConfigured: true,
  };

  test("omits workspace step when project has no connected chat workspace and omits custom instructions when off/empty", () => {
    const summary: MemberOnboardingProgressSummary = buildMemberOnboardingSteps(
      {
        config: getDefaultMemberOnboardingConfig(),
        effectivePhoneStepMode: MemberOnboardingStepMode.Optional,
        hasVerifiedPhone: false,
        isPhoneBlocked: false,
        isPhoneConfirmed: false,
        workspaceConnections: [],
        isWorkspaceConfirmed: false,
        testStatus: null,
        isTestBlocked: false,
        isTestSkipped: false,
        isCustomInstructionsAcknowledged: false,
      },
    );

    expect(
      summary.steps.map((s: MemberOnboardingStepPlan) => {
        return s.key;
      }),
    ).toEqual([
      MemberOnboardingStepKey.Phone,
      MemberOnboardingStepKey.TestPage,
    ]);
    expect(summary.isAllDone).toBe(false);
    expect(summary.estimatedMinutes).toBe(2);
  });

  test("includes workspace and custom instructions when configured and present", () => {
    const config: MemberOnboardingConfig = {
      ...getDefaultMemberOnboardingConfig(),
      phoneStepMode: MemberOnboardingStepMode.Required,
      workspaceStepMode: MemberOnboardingStepMode.Required,
      testPageStepMode: MemberOnboardingStepMode.Optional,
      customInstructionsStepMode: MemberOnboardingStepMode.Required,
      customInstructionsTitle: "SRE Handbook",
      customInstructionsMarkdown: "Read [docs](https://docs.example.com)",
    };

    const summary: MemberOnboardingProgressSummary = buildMemberOnboardingSteps(
      {
        config: config,
        effectivePhoneStepMode: MemberOnboardingStepMode.Required,
        hasVerifiedPhone: true,
        isPhoneBlocked: false,
        isPhoneConfirmed: false,
        workspaceConnections: [slackConnected, teamsConnected],
        isWorkspaceConfirmed: false,
        testStatus: null,
        isTestBlocked: false,
        isTestSkipped: false,
        isCustomInstructionsAcknowledged: false,
      },
    );

    expect(
      summary.steps.map((s: MemberOnboardingStepPlan) => {
        return {
          key: s.key,
          isRequired: s.isRequired,
          canSkip: s.canSkip,
          isDone: s.isDone,
        };
      }),
    ).toEqual([
      {
        key: MemberOnboardingStepKey.Phone,
        isRequired: true,
        canSkip: false,
        isDone: true,
      },
      {
        key: MemberOnboardingStepKey.Workspace,
        isRequired: true,
        canSkip: false,
        isDone: false,
      },
      {
        key: MemberOnboardingStepKey.TestPage,
        isRequired: false,
        canSkip: true,
        isDone: false,
      },
      {
        key: MemberOnboardingStepKey.CustomInstructions,
        isRequired: true,
        canSkip: false,
        isDone: false,
      },
    ]);
    expect(summary.estimatedMinutes).toBe(4);
  });

  test("never deadlocks a required phone or test page step when blocked by project/server setup", () => {
    const config: MemberOnboardingConfig = {
      ...getDefaultMemberOnboardingConfig(),
      phoneStepMode: MemberOnboardingStepMode.Required,
      testPageStepMode: MemberOnboardingStepMode.Required,
    };

    const blocked: MemberOnboardingProgressSummary = buildMemberOnboardingSteps(
      {
        config: config,
        effectivePhoneStepMode: MemberOnboardingStepMode.Required,
        hasVerifiedPhone: false,
        isPhoneBlocked: true,
        isPhoneConfirmed: false,
        workspaceConnections: [],
        isWorkspaceConfirmed: false,
        testStatus: null,
        isTestBlocked: true,
        isTestSkipped: false,
        isCustomInstructionsAcknowledged: false,
      },
    );

    expect(blocked.steps[0]!.isBlocked).toBe(true);
    expect(blocked.steps[0]!.canSkip).toBe(true);
    expect(blocked.steps[1]!.isBlocked).toBe(true);
    expect(blocked.steps[1]!.canSkip).toBe(true);

    const continued: MemberOnboardingProgressSummary =
      buildMemberOnboardingSteps({
        config: config,
        effectivePhoneStepMode: MemberOnboardingStepMode.Required,
        hasVerifiedPhone: false,
        isPhoneBlocked: true,
        isPhoneConfirmed: true,
        workspaceConnections: [],
        isWorkspaceConfirmed: false,
        testStatus: null,
        isTestBlocked: true,
        isTestSkipped: true,
        isCustomInstructionsAcknowledged: false,
      });

    expect(continued.isAllDone).toBe(true);
  });

  test("marks workspace step done automatically once all configured workspaces are connected", () => {
    expect(
      areAllConfiguredWorkspacesConnected([
        { ...slackConnected, isUserConnected: true },
        teamsConnected,
      ]),
    ).toBe(true);

    const summary: MemberOnboardingProgressSummary = buildMemberOnboardingSteps(
      {
        config: {
          ...getDefaultMemberOnboardingConfig(),
          phoneStepMode: MemberOnboardingStepMode.Off,
          workspaceStepMode: MemberOnboardingStepMode.Required,
          testPageStepMode: MemberOnboardingStepMode.Required,
        },
        effectivePhoneStepMode: MemberOnboardingStepMode.Off,
        hasVerifiedPhone: false,
        isPhoneBlocked: false,
        isPhoneConfirmed: false,
        workspaceConnections: [
          { ...slackConnected, isUserConnected: true },
          teamsConnected,
        ],
        isWorkspaceConfirmed: false,
        testStatus: OnCallTestPageStatus.Acknowledged,
        isTestBlocked: false,
        isTestSkipped: false,
        isCustomInstructionsAcknowledged: false,
      },
    );

    expect(summary.steps).toHaveLength(2);
    expect(summary.isAllDone).toBe(true);
  });
});
