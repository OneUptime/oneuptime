import { GuidedSetupStepProgress } from "../GuidedSetupProgress";
import { MemberWorkspaceConnection } from "./MemberOnboardingApi";
import { GuidedSetupKey } from "Common/Types/GuidedSetup/GuidedSetupRun";
import {
  DEFAULT_CUSTOM_INSTRUCTIONS_TITLE,
  MemberOnboardingConfig,
  MemberOnboardingStepKey,
  MemberOnboardingStepMode,
} from "Common/Types/MemberOnboarding/MemberOnboarding";
import { OnCallTestPageStatus } from "Common/Types/OnCallDutyPolicy/OnCallTestPage";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";

/*
 * PURE RULES AND COPY FOR GUIDED MEMBER ONBOARDING (issue #11797).
 *
 * React-free so tests exercise every mode combination (Required / Optional /
 * Off), workspace adaptation, and non-deadlocking escape hatch directly.
 */

export const MEMBER_ONBOARDING_SETUP: string = GuidedSetupKey.MemberOnboarding;

export enum MemberOnboardingRunValue {
  PhoneConfirmed = "phoneConfirmed",
  WorkspaceConfirmed = "workspaceConfirmed",
  TestExecutionLogId = "testExecutionLogId",
  TestSkipped = "testSkipped",
  CustomInstructionsAcknowledged = "customInstructionsAcknowledged",
}

export const MEMBER_ONBOARDING_COPY: {
  pageTitle: string;
  pageDescription: string;
  finishLater: string;
  requiredBadge: string;
  optionalBadge: string;
  verifiedBadge: string;
  connectedBadge: string;
  notConnectedBadge: string;
  skipForNow: string;
  continueButton: string;
  continueWithoutPhone: string;
  phoneTitle: string;
  phoneDescription: string;
  phoneOutcome: string;
  phoneHelp: string;
  phoneRequiredError: string;
  phoneBlockedHint: string;
  phoneVerifiedDone: string;
  phoneSkippedDone: string;
  phoneContinuedWithoutPhone: string;
  workspaceTitle: string;
  workspaceDescription: string;
  workspaceOutcome: string;
  workspaceHelp: string;
  workspaceRequiredError: string;
  workspaceConnectSlack: string;
  workspaceConnectTeams: string;
  workspaceNotConfigured: string;
  workspaceConnectedDone: string;
  workspaceSkippedDone: string;
  testTitle: string;
  testDescription: string;
  testOutcome: string;
  testHelp: string;
  testSendButton: string;
  testSendAnother: string;
  testPreviewHeading: string;
  testPreviewLoading: string;
  testPreviewUnavailable: string;
  testReachesNobody: string;
  testRequiredHint: string;
  testAcknowledgedDone: string;
  testSkippedDone: string;
  customTitleFallback: string;
  customDescription: string;
  customOutcome: string;
  customAcknowledgeButton: string;
  customAcknowledgedDone: string;
  customSkippedDone: string;
  summaryTitle: string;
  summaryReachRow: string;
  summaryWorkspaceRow: string;
  summaryTestRow: string;
  summaryInstructionsRow: string;
  summaryNextTitle: string;
  summaryNotTested: string;
  summaryTested: string;
  summaryInstructionsRead: string;
  summaryInstructionsSkipped: string;
  summaryNoneConnected: string;
  summaryNoMethods: string;
  goToHome: string;
  runAgain: string;
  nextHowToReachMe: string;
  nextSetupChecklist: string;
  nextNotificationMethods: string;
  nextCalendarFeed: string;
} = {
  pageTitle: translationKey("Get ready for on-call and notifications"),
  pageDescription: translationKey(
    "Verify how OneUptime reaches you, connect your team workspace, and send yourself a test page.",
  ),
  finishLater: translationKey("Finish later"),
  requiredBadge: translationKey("Required"),
  optionalBadge: translationKey("Optional"),
  verifiedBadge: translationKey("Verified"),
  connectedBadge: translationKey("Connected"),
  notConnectedBadge: translationKey("Not connected"),
  skipForNow: translationKey("Skip for now"),
  continueButton: translationKey("Continue"),
  continueWithoutPhone: translationKey("Continue without phone for now"),
  phoneTitle: translationKey("How OneUptime reaches you"),
  phoneDescription: translationKey(
    "Verify your phone number for SMS and calls, and check your email and push notifications.",
  ),
  phoneOutcome: translationKey(
    "Pages can reach you on your verified contact methods.",
  ),
  phoneHelp: translationKey(
    "Add your phone number once to receive both SMS and voice call pages. A single text code verifies both.",
  ),
  phoneRequiredError: translationKey(
    "Add and verify a phone number to complete this step.",
  ),
  phoneBlockedHint: translationKey(
    "SMS and calls are currently unavailable in this project. You can continue now and add a phone number later.",
  ),
  phoneVerifiedDone: translationKey("Phone verified"),
  phoneSkippedDone: translationKey("Skipped for now"),
  phoneContinuedWithoutPhone: translationKey("Continued without phone"),
  workspaceTitle: translationKey("Connect your chat account"),
  workspaceDescription: translationKey(
    "Link your account so you can acknowledge and manage incidents from chat.",
  ),
  workspaceOutcome: translationKey(
    "Your chat account is linked so actions run as you.",
  ),
  workspaceHelp: translationKey(
    "Connect your account in the chat workspace this project uses to receive direct messages and act on incidents as yourself.",
  ),
  workspaceRequiredError: translationKey(
    "Connect your workspace account to complete this step.",
  ),
  workspaceConnectSlack: translationKey("Connect my Slack account"),
  workspaceConnectTeams: translationKey("Connect my Microsoft Teams account"),
  workspaceNotConfigured: translationKey(
    "This server does not have sign-in configured for this workspace yet.",
  ),
  workspaceConnectedDone: translationKey("Workspace account connected"),
  workspaceSkippedDone: translationKey("Skipped for now"),
  testTitle: translationKey("Send yourself a test page"),
  testDescription: translationKey(
    "Confirm alerts actually arrive on your devices before you are on call.",
  ),
  testOutcome: translationKey("A test page proved notifications reach you."),
  testHelp: translationKey(
    "Send a safe TEST page through your notification rules. No incident is created and nobody else is paged.",
  ),
  testSendButton: translationKey("Send me a test page"),
  testSendAnother: translationKey("Send another test page"),
  testPreviewHeading: translationKey("This test page will notify you on:"),
  testPreviewLoading: translationKey(
    "Checking how a test page will reach you...",
  ),
  testPreviewUnavailable: translationKey(
    "Could not load a test page preview right now. You can try again or continue.",
  ),
  testReachesNobody: translationKey(
    "No verified channel can receive a test page yet. Verify a method above or update How to Reach Me.",
  ),
  testRequiredHint: translationKey(
    "Acknowledge the test page from your message to finish this step.",
  ),
  testAcknowledgedDone: translationKey("Test page acknowledged"),
  testSkippedDone: translationKey("Skipped for now"),
  customTitleFallback: translationKey(DEFAULT_CUSTOM_INSTRUCTIONS_TITLE),
  customDescription: translationKey(
    "Review your team's on-call handbook and onboarding instructions.",
  ),
  customOutcome: translationKey("You reviewed your team's instructions."),
  customAcknowledgeButton: translationKey("I've read these instructions"),
  customAcknowledgedDone: translationKey("Reviewed"),
  customSkippedDone: translationKey("Skipped for now"),
  summaryTitle: translationKey("You're all set"),
  summaryReachRow: translationKey("How you're reached"),
  summaryWorkspaceRow: translationKey("Chat workspace"),
  summaryTestRow: translationKey("Test page"),
  summaryInstructionsRow: translationKey("Team instructions"),
  summaryNextTitle: translationKey("Where to go next"),
  summaryNotTested: translationKey("Not tested yet"),
  summaryTested: translationKey("Sent and acknowledged"),
  summaryInstructionsRead: translationKey("Reviewed"),
  summaryInstructionsSkipped: translationKey("Skipped"),
  summaryNoneConnected: translationKey("Not connected yet"),
  summaryNoMethods: translationKey("No verified notification methods yet"),
  goToHome: translationKey("Go to Home"),
  runAgain: translationKey("Review setup again"),
  nextHowToReachMe: translationKey("How to Reach Me"),
  nextSetupChecklist: translationKey("Setup Checklist"),
  nextNotificationMethods: translationKey("Notification Methods"),
  nextCalendarFeed: translationKey("On-Call Calendar Feed"),
};

export interface MemberOnboardingStepPlan extends GuidedSetupStepProgress {
  key: MemberOnboardingStepKey;
  mode: MemberOnboardingStepMode.Required | MemberOnboardingStepMode.Optional;
  isRequired: boolean;
  isBlocked: boolean;
  canSkip: boolean;
}

export interface BuildMemberOnboardingStepsInput {
  config: MemberOnboardingConfig;
  effectivePhoneStepMode: MemberOnboardingStepMode;
  hasVerifiedPhone: boolean;
  isPhoneBlocked: boolean;
  isPhoneConfirmed: boolean;
  workspaceConnections: ReadonlyArray<MemberWorkspaceConnection>;
  isWorkspaceConfirmed: boolean;
  testStatus: OnCallTestPageStatus | null;
  isTestBlocked: boolean;
  isTestSkipped: boolean;
  isCustomInstructionsAcknowledged: boolean;
}

export interface MemberOnboardingProgressSummary {
  steps: Array<MemberOnboardingStepPlan>;
  isAllDone: boolean;
  estimatedMinutes: number;
}

export const areAllConfiguredWorkspacesConnected: (
  connections: ReadonlyArray<MemberWorkspaceConnection>,
) => boolean = (
  connections: ReadonlyArray<MemberWorkspaceConnection>,
): boolean => {
  const configurable: Array<MemberWorkspaceConnection> = connections.filter(
    (connection: MemberWorkspaceConnection): boolean => {
      return connection.isProjectConnected && connection.isAppConfigured;
    },
  );

  if (configurable.length === 0) {
    return true;
  }

  return configurable.every(
    (connection: MemberWorkspaceConnection): boolean => {
      return connection.isUserConnected;
    },
  );
};

export const buildMemberOnboardingSteps: (
  input: BuildMemberOnboardingStepsInput,
) => MemberOnboardingProgressSummary = (
  input: BuildMemberOnboardingStepsInput,
): MemberOnboardingProgressSummary => {
  const steps: Array<MemberOnboardingStepPlan> = [];

  if (input.effectivePhoneStepMode !== MemberOnboardingStepMode.Off) {
    const isRequired: boolean =
      input.effectivePhoneStepMode === MemberOnboardingStepMode.Required;
    const isBlocked: boolean = !input.hasVerifiedPhone && input.isPhoneBlocked;
    const isDone: boolean = isRequired
      ? input.hasVerifiedPhone || (isBlocked && input.isPhoneConfirmed)
      : input.isPhoneConfirmed;

    steps.push({
      key: MemberOnboardingStepKey.Phone,
      mode: input.effectivePhoneStepMode,
      isRequired: isRequired,
      isBlocked: isBlocked,
      canSkip: !isRequired || isBlocked,
      isDone: isDone,
    });
  }

  const projectWorkspaces: Array<MemberWorkspaceConnection> =
    input.workspaceConnections.filter(
      (connection: MemberWorkspaceConnection): boolean => {
        return connection.isProjectConnected;
      },
    );

  if (
    input.config.workspaceStepMode !== MemberOnboardingStepMode.Off &&
    projectWorkspaces.length > 0
  ) {
    const isRequired: boolean =
      input.config.workspaceStepMode === MemberOnboardingStepMode.Required;
    const hasConfigurableWorkspace: boolean = projectWorkspaces.some(
      (connection: MemberWorkspaceConnection): boolean => {
        return connection.isAppConfigured;
      },
    );
    const allConnected: boolean =
      areAllConfiguredWorkspacesConnected(projectWorkspaces);
    const isBlocked: boolean = !hasConfigurableWorkspace;
    const isDone: boolean = isRequired
      ? (hasConfigurableWorkspace && allConnected) ||
        (isBlocked && input.isWorkspaceConfirmed)
      : allConnected || input.isWorkspaceConfirmed;

    steps.push({
      key: MemberOnboardingStepKey.Workspace,
      mode: input.config.workspaceStepMode,
      isRequired: isRequired,
      isBlocked: isBlocked,
      canSkip: !isRequired || isBlocked,
      isDone: isDone,
    });
  }

  if (input.config.testPageStepMode !== MemberOnboardingStepMode.Off) {
    const isRequired: boolean =
      input.config.testPageStepMode === MemberOnboardingStepMode.Required;
    const isAcknowledged: boolean =
      input.testStatus === OnCallTestPageStatus.Acknowledged;
    const isBlocked: boolean = !isAcknowledged && input.isTestBlocked;
    const isDone: boolean = isRequired
      ? isAcknowledged || (isBlocked && input.isTestSkipped)
      : isAcknowledged || input.isTestSkipped;

    steps.push({
      key: MemberOnboardingStepKey.TestPage,
      mode: input.config.testPageStepMode,
      isRequired: isRequired,
      isBlocked: isBlocked,
      canSkip: !isRequired || isBlocked,
      isDone: isDone,
    });
  }

  if (
    input.config.customInstructionsStepMode !== MemberOnboardingStepMode.Off &&
    input.config.customInstructionsMarkdown.trim().length > 0
  ) {
    const isRequired: boolean =
      input.config.customInstructionsStepMode ===
      MemberOnboardingStepMode.Required;

    steps.push({
      key: MemberOnboardingStepKey.CustomInstructions,
      mode: input.config.customInstructionsStepMode,
      isRequired: isRequired,
      isBlocked: false,
      canSkip: !isRequired,
      isDone: input.isCustomInstructionsAcknowledged,
    });
  }

  const isAllDone: boolean = steps.every(
    (step: MemberOnboardingStepPlan): boolean => {
      return step.isDone;
    },
  );

  return {
    steps: steps,
    isAllDone: isAllDone,
    estimatedMinutes: Math.max(1, Math.min(5, steps.length)),
  };
};
