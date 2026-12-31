import GuidedSetupFrame, { GuidedSetupFrameStep } from "../GuidedSetupFrame";
import GuidedSetupRunStore, {
  GuidedSetupRun,
  GuidedSetupRunSync,
  getFirstOpenStepKey,
} from "../GuidedSetupProgress";
import GuidedSetupSummaryCard, {
  GuidedSetupSummaryDetailRow,
  GuidedSetupSummaryNextLink,
} from "../GuidedSetupSummaryCard";
import useGuidedSetupRunSync from "../UseGuidedSetupRunSync";
import {
  CALL_METHOD_TYPE,
  EMAIL_METHOD_TYPE,
  ON_CALL_SETUP_COPY,
  PHONE_BALANCE_FLOOR_IN_USD_CENTS,
  PUSH_METHOD_TYPE,
  PhoneChannelFacts,
  ReachMethod,
  SMS_METHOD_TYPE,
  canAddPhone,
  formatUsdCents,
  getPhoneBreaks,
  getVerifiedMethodsOfType,
  isPhoneBalanceTooLow,
  isServerWithoutTwilio,
  parsePhoneNumber,
} from "../OnCall/OnCallSetup";
import OnCallSetupApi, {
  MyReach,
  ProjectPhoneFacts,
} from "../OnCall/OnCallSetupApi";
import MemberOnboardingApi, {
  MemberOnboardingWorkspaceType,
  MemberWorkspaceConnection,
  consumeLastOnboardingOAuthProvider,
} from "./MemberOnboardingApi";
import {
  MEMBER_ONBOARDING_COPY,
  MEMBER_ONBOARDING_SETUP,
  MemberOnboardingProgressSummary,
  MemberOnboardingRunValue,
  MemberOnboardingStepPlan,
  areAllConfiguredWorkspacesConnected,
  buildMemberOnboardingSteps,
} from "./MemberOnboardingSetup";
import AppLink from "../../AppLink/AppLink";
import {
  getBreakSentence,
  getChannelName,
} from "../../Monitor/Overview/WhoIsToldWords";
import {
  BrowserPushError,
  BrowserPushProblem,
  getBrowserPushProblemMessage,
} from "../../NotificationMethods/BrowserPushRegistration";
import MobileAppCodes from "../../NotificationMethods/MobileAppCodes";
import {
  canChangeProjectNotificationChannels,
  isKnownNotToChangeProjectNotificationChannels,
} from "../../NotificationMethods/ProjectNotificationChannels";
import {
  ChannelGatedMethodList,
  ProjectNotificationChannel,
  getChannelGatedMethodList,
} from "../../NotificationMethods/ProjectNotificationChannelsCopy";
import { PUSH_NOTIFICATIONS_TURNED_OFF_NOTICE } from "../../NotificationMethods/PushNotificationsTurnedOff";
import { VerificationCodeChannel } from "../../NotificationMethods/VerificationCodeChannels";
import VerificationCodeModal from "../../NotificationMethods/VerificationCodeModal";
import OnCallTestPageApi from "../../OnCallTestPage/OnCallTestPageApi";
import {
  OnCallTestPageSeverityOption,
  loadSeverityOptions,
} from "../../OnCallTestPage/OnCallTestPageSeverities";
import {
  PreviewLevel,
  describeTestPageCost,
  doesTestPageAnybody,
} from "../../OnCallTestPage/SendTestPageModal";
import TestPageResult from "../../OnCallTestPage/TestPageResult";
import ConnectCallbackNotice, {
  ConnectCallbackNoticeState,
  useConnectCallbackNotice,
} from "../../Workspace/ConnectCallbackNotice";
import PageMap from "../../../Utils/PageMap";
import { usePushNotificationsTurnedOff } from "../../../Utils/PushNotificationsTurnedOff";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import {
  ServerEmail,
  cannotSendEmail,
  getAdminServerSetupUrl,
  useServerEmail,
} from "../../../Utils/ServerEmail";
import Route from "Common/Types/API/Route";
import {
  MobileAppOffer,
  getMobileAppOffer,
} from "Common/Types/HelpAndSupport/HelpAndSupport";
import IconProp from "Common/Types/Icon/IconProp";
import {
  MemberOnboardingAnswer,
  MemberOnboardingStepKey,
  getEmptyMemberOnboardingAnswer,
} from "Common/Types/MemberOnboarding/MemberOnboarding";
import {
  WhoIsToldBreak,
  WhoIsToldBreakKind,
  WhoIsToldFix,
  WhoIsToldServerChannel,
  makeWhoIsToldBreak,
} from "Common/Types/Monitor/WhoIsTold";
import { OnCallPageChannel } from "Common/Types/OnCallDutyPolicy/OnCallPageChannel";
import {
  OnCallTestPagePreview,
  OnCallTestPageResult,
  OnCallTestPageStatus,
} from "Common/Types/OnCallDutyPolicy/OnCallTestPage";
import { phoneNumberInLine } from "Common/Types/PhoneNumberDirection";
import { ProjectCanSendAnswer } from "Common/Types/ServerSending/ProjectCanSend";
import {
  ServerChannelStatus,
  ServerSendingChannel,
  ServerSendingState,
  ServerSendingStatusAnswer,
} from "Common/Types/ServerSending/ServerSendingStatus";
import { ConnectProvider } from "Common/Types/Workspace/ConnectCallback";
import WorkspaceType from "Common/Types/Workspace/WorkspaceType";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import ButtonType from "Common/UI/Components/Button/ButtonTypes";
import { ErrorInSentence } from "Common/UI/Components/ErrorMessage/ErrorSentence";
import Icon from "Common/UI/Components/Icon/Icon";
import Input from "Common/UI/Components/Input/Input";
import InlineLoadingLine from "Common/UI/Components/Loader/InlineLoadingLine";
import MarkdownViewer from "Common/UI/Components/Markdown.tsx/LazyMarkdownViewer";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import Pill, { PillSize } from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import { BILLING_ENABLED } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import { useHelpAndSupport } from "Common/UI/Utils/HelpAndSupport";
import { joinList } from "Common/UI/Utils/ListSeparator";
import Navigation from "Common/UI/Utils/Navigation";
import ProjectUtil from "Common/UI/Utils/Project";
import {
  useProjectCanSend,
  useServerSendingStatus,
} from "Common/UI/Utils/ServerSending";
import Toast from "Common/UI/Utils/Toast";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import UserUtil from "Common/UI/Utils/User";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";

/*
 * GUIDED MEMBER ONBOARDING FLOW (issue #11797).
 *
 * Walks a project member through their personal setup on one focused page:
 *   1. How OneUptime reaches you (email status, phone add + SMS/call verification, push/app)
 *   2. Connect your chat workspace account (Slack / Microsoft Teams, when connected on the project)
 *   3. Send yourself a test page (inline preview + send + live delivery & acknowledgement status)
 *   4. Team instructions (optional project-configured Markdown & safe links)
 *
 * Steps adapt automatically to project configuration (Required / Optional / Off)
 * and server capabilities without ever deadlocking a responder.
 */

const ACTIONS_CLASS_NAME: string = "flex flex-wrap items-center gap-3";
const LINK_CLASS_NAME: string =
  "text-sm font-medium text-indigo-600 hover:text-indigo-800 underline-offset-2 hover:underline";

const NOT_KNOWN_PHONE_FACTS: ProjectPhoneFacts = {
  isSmsOn: null,
  isCallOn: null,
  balanceInUSDCents: null,
};

const routeOf: (page: PageMap) => Route = (page: PageMap): Route => {
  return RouteUtil.populateRouteParams(RouteMap[page] as Route);
};

const canServerSend: (
  status: ServerSendingStatusAnswer | null,
  channel: ServerSendingChannel,
) => boolean | null = (
  status: ServerSendingStatusAnswer | null,
  channel: ServerSendingChannel,
): boolean | null => {
  const entry: ServerChannelStatus | undefined = status?.channels.find(
    (candidate: ServerChannelStatus): boolean => {
      return candidate.channel === channel;
    },
  );

  if (!entry) {
    return null;
  }

  return entry.state !== ServerSendingState.NotSetUp;
};

const MemberOnboardingGuidedSetup: FunctionComponent = (): ReactElement => {
  const translator: Translator = useTranslator();
  const mobileAppOffer: MobileAppOffer | null =
    getMobileAppOffer(useHelpAndSupport());
  const isPushTurnedOff: boolean = usePushNotificationsTurnedOff() === true;
  const serverEmail: ServerEmail = useServerEmail();
  const sendingStatus: ServerSendingStatusAnswer | null =
    useServerSendingStatus();
  const projectCanSend: ProjectCanSendAnswer | null = useProjectCanSend();

  const projectId: string = ProjectUtil.getCurrentProjectId()?.toString() || "";
  const userId: string = UserUtil.getUserId()?.toString() || "";

  // Remember which chat provider started OAuth so returning with ?error= names that provider.
  const [oauthNoticeProvider] = useState<
    ConnectProvider.Slack | ConnectProvider.MicrosoftTeams
  >(() => {
    return consumeLastOnboardingOAuthProvider() || ConnectProvider.Slack;
  });

  const connectCallback: ConnectCallbackNoticeState = useConnectCallbackNotice({
    provider: oauthNoticeProvider,
  });

  const store: GuidedSetupRunStore = useMemo(() => {
    return new GuidedSetupRunStore({
      setup: MEMBER_ONBOARDING_SETUP,
      projectId: projectId,
      userId: userId,
    });
  }, [projectId, userId]);

  const runSync: GuidedSetupRunSync = useGuidedSetupRunSync(store);

  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [loadError, setLoadError] = useState<string>("");
  const [answer, setAnswer] = useState<MemberOnboardingAnswer>(
    getEmptyMemberOnboardingAnswer(),
  );
  const [run, setRun] = useState<GuidedSetupRun>({});
  const [reach, setReach] = useState<MyReach | null>(null);
  const [phoneFacts, setPhoneFacts] = useState<ProjectPhoneFacts>(
    NOT_KNOWN_PHONE_FACTS,
  );
  const [workspaces, setWorkspaces] = useState<
    Array<MemberWorkspaceConnection>
  >([]);
  const [openStepKey, setOpenStepKey] = useState<string | null>(
    MemberOnboardingStepKey.Phone,
  );

  // Step 1: Phone & Push
  const [phoneText, setPhoneText] = useState<string>("");
  const [phoneError, setPhoneError] = useState<string>("");
  const [stepError, setStepError] = useState<string>("");
  const [isSaving, setIsSaving] = useState<boolean>(false);
  const [verifying, setVerifying] = useState<{
    id: string;
    phone: string;
  } | null>(null);
  const [isRegisteringBrowser, setIsRegisteringBrowser] =
    useState<boolean>(false);
  const [browserPushError, setBrowserPushError] = useState<{
    problem: BrowserPushProblem | null;
    message: string;
  } | null>(null);
  const [isAppCodesOpen, setIsAppCodesOpen] = useState<boolean>(false);

  // Step 2: Workspace OAuth
  const [connectingWorkspace, setConnectingWorkspace] =
    useState<MemberOnboardingWorkspaceType | null>(null);

  // Step 3: Inline test page
  const [topSeverity, setTopSeverity] =
    useState<OnCallTestPageSeverityOption | null>(null);
  const [testPreview, setTestPreview] = useState<OnCallTestPagePreview | null>(
    null,
  );
  const [isPreviewLoading, setIsPreviewLoading] = useState<boolean>(false);
  const [previewError, setPreviewError] = useState<string>("");
  const [isSendingTest, setIsSendingTest] = useState<boolean>(false);
  const [testSendError, setTestSendError] = useState<string>("");
  const [testResult, setTestResult] = useState<OnCallTestPageResult | null>(
    null,
  );

  const hasMarkedCompletedRef: React.MutableRefObject<boolean> =
    useRef<boolean>(false);

  const saveRun: (
    patch: Record<string, string | boolean | null>,
  ) => GuidedSetupRun = (
    patch: Record<string, string | boolean | null>,
  ): GuidedSetupRun => {
    const next: GuidedSetupRun = store.save(patch);
    setRun(next);
    return next;
  };

  const refreshReach: (refresh: boolean) => Promise<MyReach | null> = async (
    refresh: boolean,
  ): Promise<MyReach | null> => {
    const next: MyReach | null = await OnCallSetupApi.loadMyReach(
      refresh,
    ).catch(() => {
      return null;
    });
    setReach(next);
    return next;
  };

  const refreshTestPreview: (
    severity: OnCallTestPageSeverityOption | null,
  ) => Promise<void> = async (
    severity: OnCallTestPageSeverityOption | null,
  ): Promise<void> => {
    if (!severity) {
      setTestPreview(null);
      return;
    }

    setIsPreviewLoading(true);
    setPreviewError("");

    try {
      const preview: OnCallTestPagePreview = await OnCallTestPageApi.preview({
        target: { kind: "self" },
        severity: {
          recordKind: severity.recordKind,
          severityId: severity.severityId,
        },
      });
      setTestPreview(preview);
    } catch (err) {
      setTestPreview(null);
      setPreviewError(API.getFriendlyMessage(err));
    } finally {
      setIsPreviewLoading(false);
    }
  };

  // Initial load: config, current run, contact methods, phone facts, workspaces, severities.
  useEffect(() => {
    let isActive: boolean = true;

    const load: () => Promise<void> = async (): Promise<void> => {
      const [
        loadedAnswer,
        loadedRun,
        loadedReach,
        loadedPhoneFacts,
        loadedWorkspaces,
        loadedSeverities,
      ]: [
        MemberOnboardingAnswer,
        GuidedSetupRun,
        MyReach | null,
        ProjectPhoneFacts,
        Array<MemberWorkspaceConnection>,
        Array<OnCallTestPageSeverityOption>,
      ] = await Promise.all([
        MemberOnboardingApi.getAnswer(),
        store.load(),
        OnCallSetupApi.loadMyReach(false).catch(() => {
          return null;
        }),
        OnCallSetupApi.loadProjectPhoneFacts(),
        MemberOnboardingApi.loadWorkspaceConnections(),
        loadSeverityOptions().catch(() => {
          return [];
        }),
      ]);

      let loadedTestResult: OnCallTestPageResult | null = null;
      const existingTestId: string | boolean | undefined =
        loadedRun[MemberOnboardingRunValue.TestExecutionLogId];

      if (typeof existingTestId === "string" && existingTestId) {
        loadedTestResult = await OnCallTestPageApi.getResult(
          existingTestId,
        ).catch(() => {
          return null;
        });
      }

      if (!isActive) {
        return;
      }

      const initialSeverity: OnCallTestPageSeverityOption | null =
        loadedSeverities[0] || null;

      setAnswer(loadedAnswer);
      setRun(loadedRun);
      setReach(loadedReach);
      setPhoneFacts(loadedPhoneFacts);
      setWorkspaces(loadedWorkspaces);
      setTopSeverity(initialSeverity);
      setTestResult(loadedTestResult);

      const loadedPhones: Array<ReachMethod> = getVerifiedMethodsOfType(
        loadedReach?.methods || [],
        [SMS_METHOD_TYPE, CALL_METHOD_TYPE],
      );

      const initialChannelFacts: PhoneChannelFacts = {
        isBillingEnabled: BILLING_ENABLED,
        isSmsOn: loadedPhoneFacts.isSmsOn,
        isCallOn: loadedPhoneFacts.isCallOn,
        balanceInUSDCents: loadedPhoneFacts.balanceInUSDCents,
        serverCanSendSms: projectCanSend
          ? projectCanSend.sms
          : canServerSend(sendingStatus, ServerSendingChannel.SMS),
        serverCanCall: projectCanSend
          ? projectCanSend.call
          : canServerSend(sendingStatus, ServerSendingChannel.Call),
      };

      const initialProgress: MemberOnboardingProgressSummary =
        buildMemberOnboardingSteps({
          config: loadedAnswer.config,
          effectivePhoneStepMode: loadedAnswer.effectivePhoneStepMode,
          hasVerifiedPhone: loadedPhones.length > 0,
          isPhoneBlocked: !canAddPhone(initialChannelFacts),
          isPhoneConfirmed:
            loadedRun[MemberOnboardingRunValue.PhoneConfirmed] === true,
          workspaceConnections: loadedWorkspaces,
          isWorkspaceConfirmed:
            loadedRun[MemberOnboardingRunValue.WorkspaceConfirmed] === true,
          testStatus: loadedTestResult?.status || null,
          isTestBlocked: false,
          isTestSkipped:
            loadedRun[MemberOnboardingRunValue.TestSkipped] === true,
          isCustomInstructionsAcknowledged:
            loadedRun[
              MemberOnboardingRunValue.CustomInstructionsAcknowledged
            ] === true,
        });

      setOpenStepKey(getFirstOpenStepKey(initialProgress.steps));
      setIsLoading(false);

      if (initialSeverity) {
        void refreshTestPreview(initialSeverity);
      }
    };

    load().catch((err: Error) => {
      if (isActive) {
        setLoadError(API.getFriendlyMessage(err));
        setIsLoading(false);
      }
    });

    return () => {
      isActive = false;
    };
  }, [store]);

  const methods: Array<ReachMethod> = reach?.methods || [];
  const emails: Array<ReachMethod> = getVerifiedMethodsOfType(methods, [
    EMAIL_METHOD_TYPE,
  ]);
  const phones: Array<ReachMethod> = getVerifiedMethodsOfType(methods, [
    SMS_METHOD_TYPE,
    CALL_METHOD_TYPE,
  ]);
  const pushes: Array<ReachMethod> = getVerifiedMethodsOfType(methods, [
    PUSH_METHOD_TYPE,
  ]);
  const hasSmsNumber: boolean = phones.some((method: ReachMethod): boolean => {
    return method.methodType === SMS_METHOD_TYPE;
  });

  const channelFacts: PhoneChannelFacts = {
    isBillingEnabled: BILLING_ENABLED,
    isSmsOn: phoneFacts.isSmsOn,
    isCallOn: phoneFacts.isCallOn,
    balanceInUSDCents: phoneFacts.balanceInUSDCents,
    serverCanSendSms: projectCanSend
      ? projectCanSend.sms
      : canServerSend(sendingStatus, ServerSendingChannel.SMS),
    serverCanCall: projectCanSend
      ? projectCanSend.call
      : canServerSend(sendingStatus, ServerSendingChannel.Call),
  };

  const phoneBlocked: boolean = !canAddPhone(channelFacts);
  const testReachesNobody: boolean =
    Boolean(testPreview) && !doesTestPageAnybody(testPreview, false);
  const isTestBlocked: boolean =
    testReachesNobody ||
    Boolean(previewError) ||
    (!isPreviewLoading && !topSeverity);

  const progress: MemberOnboardingProgressSummary = buildMemberOnboardingSteps({
    config: answer.config,
    effectivePhoneStepMode: answer.effectivePhoneStepMode,
    hasVerifiedPhone: phones.length > 0,
    isPhoneBlocked: phoneBlocked,
    isPhoneConfirmed: run[MemberOnboardingRunValue.PhoneConfirmed] === true,
    workspaceConnections: workspaces,
    isWorkspaceConfirmed:
      run[MemberOnboardingRunValue.WorkspaceConfirmed] === true,
    testStatus: testResult?.status || null,
    isTestBlocked: isTestBlocked,
    isTestSkipped: run[MemberOnboardingRunValue.TestSkipped] === true,
    isCustomInstructionsAcknowledged:
      run[MemberOnboardingRunValue.CustomInstructionsAcknowledged] === true,
  });

  // Refresh the test page preview whenever the Test Page step opens.
  useEffect(() => {
    if (openStepKey === MemberOnboardingStepKey.TestPage && topSeverity) {
      void refreshTestPreview(topSeverity);
    }
  }, [openStepKey, topSeverity, phones.length, pushes.length]);

  // Mark onboarding complete on the server once every active step is finished and summary opens.
  useEffect(() => {
    if (
      !isLoading &&
      !loadError &&
      progress.isAllDone &&
      openStepKey === null &&
      !hasMarkedCompletedRef.current
    ) {
      hasMarkedCompletedRef.current = true;
      MemberOnboardingApi.markCompleted().catch(() => {
        // Non-blocking: the user still sees their completion summary.
      });
    }
  }, [isLoading, loadError, progress.isAllDone, openStepKey]);

  if (isLoading) {
    return <PageSkeleton />;
  }

  if (loadError) {
    return <Alert type={AlertType.DANGER} title={loadError} />;
  }

  const advanceAfterStep: (
    currentKey: MemberOnboardingStepKey,
    nextOverrides?: Partial<{
      hasVerifiedPhone: boolean;
      isPhoneConfirmed: boolean;
      isWorkspaceConfirmed: boolean;
      testStatus: OnCallTestPageStatus | null;
      isTestSkipped: boolean;
      isCustomInstructionsAcknowledged: boolean;
    }>,
  ) => void = (
    currentKey: MemberOnboardingStepKey,
    nextOverrides?: Partial<{
      hasVerifiedPhone: boolean;
      isPhoneConfirmed: boolean;
      isWorkspaceConfirmed: boolean;
      testStatus: OnCallTestPageStatus | null;
      isTestSkipped: boolean;
      isCustomInstructionsAcknowledged: boolean;
    }>,
  ): void => {
    const nextProgress: MemberOnboardingProgressSummary =
      buildMemberOnboardingSteps({
        config: answer.config,
        effectivePhoneStepMode: answer.effectivePhoneStepMode,
        hasVerifiedPhone: nextOverrides?.hasVerifiedPhone ?? phones.length > 0,
        isPhoneBlocked: phoneBlocked,
        isPhoneConfirmed:
          nextOverrides?.isPhoneConfirmed ??
          run[MemberOnboardingRunValue.PhoneConfirmed] === true,
        workspaceConnections: workspaces,
        isWorkspaceConfirmed:
          nextOverrides?.isWorkspaceConfirmed ??
          run[MemberOnboardingRunValue.WorkspaceConfirmed] === true,
        testStatus:
          nextOverrides?.testStatus !== undefined
            ? nextOverrides.testStatus
            : testResult?.status || null,
        isTestBlocked: isTestBlocked,
        isTestSkipped:
          nextOverrides?.isTestSkipped ??
          run[MemberOnboardingRunValue.TestSkipped] === true,
        isCustomInstructionsAcknowledged:
          nextOverrides?.isCustomInstructionsAcknowledged ??
          run[MemberOnboardingRunValue.CustomInstructionsAcknowledged] === true,
      });

    const currentIndex: number = nextProgress.steps.findIndex(
      (step: MemberOnboardingStepPlan): boolean => {
        return step.key === currentKey;
      },
    );

    const nextOpen: MemberOnboardingStepPlan | undefined = nextProgress.steps
      .slice(currentIndex + 1)
      .find((step: MemberOnboardingStepPlan): boolean => {
        return !step.isDone;
      });

    setOpenStepKey(
      nextOpen ? nextOpen.key : getFirstOpenStepKey(nextProgress.steps),
    );
  };

  const describeMethods: (list: Array<ReachMethod>) => string = (
    list: Array<ReachMethod>,
  ): string => {
    return joinList(
      list.map((method: ReachMethod): string => {
        const channel: string = getChannelName(
          method.methodType as OnCallPageChannel,
          translator,
        );

        // Set apart: a Persian line puts its dots last ("mple•••").
        const address: string = phoneNumberInLine(
          method.maskedIdentifier,
          translator.language,
        );

        return address ? `${channel} · ${address}` : channel;
      }),
    );
  };

  const renderModePill: (plan: MemberOnboardingStepPlan) => ReactElement = (
    plan: MemberOnboardingStepPlan,
  ): ReactElement => {
    return (
      <div className="mb-3 flex flex-wrap items-center gap-2">
        <Pill
          text={
            plan.isRequired
              ? MEMBER_ONBOARDING_COPY.requiredBadge
              : MEMBER_ONBOARDING_COPY.optionalBadge
          }
          tone={plan.isRequired ? PillTone.Info : PillTone.Neutral}
          size={PillSize.Small}
          isDotHidden={true}
          dataTestId={`member-onboarding-step-${plan.key}-mode`}
        />
      </div>
    );
  };

  /*
   * STEP 1: HOW ONEUPTIME REACHES YOU (EMAIL, PHONE, PUSH)
   */
  const phoneBreaks: Array<WhoIsToldBreak> = getPhoneBreaks(channelFacts);
  const phoneOffBreaks: Array<WhoIsToldBreak> = phoneBreaks.filter(
    (brk: WhoIsToldBreak): boolean => {
      return brk.kind === WhoIsToldBreakKind.ChannelOff;
    },
  );
  const channelsOff: Array<ProjectNotificationChannel> = [];

  if (phoneFacts.isSmsOn === false) {
    channelsOff.push(ProjectNotificationChannel.SMS);
  }

  if (phoneFacts.isCallOn === false) {
    channelsOff.push(ProjectNotificationChannel.Call);
  }

  const mayTurnOnPhone: boolean =
    channelsOff.length > 0 &&
    canChangeProjectNotificationChannels([
      ProjectNotificationChannel.SMS,
      ProjectNotificationChannel.Call,
    ]);

  const hasNoTwilio: boolean = isServerWithoutTwilio(channelFacts);
  const hasLowPhoneBalance: boolean = isPhoneBalanceTooLow(channelFacts);
  const hasPhoneWarning: boolean =
    hasNoTwilio || phoneOffBreaks.length > 0 || hasLowPhoneBalance;

  const turnOnPhone: () => Promise<void> = async (): Promise<void> => {
    setStepError("");
    setIsSaving(true);

    try {
      await OnCallSetupApi.turnOnPhoneChannels();
      setPhoneFacts({
        ...phoneFacts,
        isSmsOn: true,
        isCallOn: true,
      });
    } catch (err) {
      setStepError(API.getFriendlyMessage(err));
    }

    setIsSaving(false);
  };

  const onPhoneVerified: (phone: string) => Promise<void> = async (
    phone: string,
  ): Promise<void> => {
    if (phoneFacts.isCallOn !== false) {
      await OnCallSetupApi.addCallNumber(phone).catch(() => {
        return null;
      });
    }

    setPhoneText("");
    setStepError("");
    await refreshReach(true);
  };

  const sendSmsCode: () => Promise<void> = async (): Promise<void> => {
    const phone: string | null = parsePhoneNumber(phoneText);

    if (!phone) {
      setPhoneError(
        translator.translateText(ON_CALL_SETUP_COPY.phoneError) || "",
      );
      return;
    }

    setPhoneError("");
    setStepError("");
    setIsSaving(true);

    try {
      const added: { id: string; isVerified: boolean } =
        await OnCallSetupApi.addSmsNumber(phone);

      if (added.isVerified) {
        await onPhoneVerified(phone);
      } else {
        setVerifying({ id: added.id, phone: phone });
      }
    } catch (err) {
      setStepError(API.getFriendlyMessage(err));
    }

    setIsSaving(false);
  };

  const registerThisBrowser: () => Promise<void> = async (): Promise<void> => {
    setBrowserPushError(null);
    setIsRegisteringBrowser(true);

    try {
      await OnCallSetupApi.registerThisBrowser();
      Toast.success(
        translator.translateText(ON_CALL_SETUP_COPY.browserRegistered) ||
          ON_CALL_SETUP_COPY.browserRegistered,
      );
      await refreshReach(true);
    } catch (err) {
      setBrowserPushError(
        err instanceof BrowserPushError
          ? { problem: err.problem, message: "" }
          : { problem: null, message: API.getFriendlyMessage(err) },
      );
    }

    setIsRegisteringBrowser(false);
  };

  const browserPushProblem: BrowserPushProblem | null =
    OnCallSetupApi.getBrowserPushProblem();

  const renderPhoneStepContent: (
    plan: MemberOnboardingStepPlan,
  ) => ReactElement = (plan: MemberOnboardingStepPlan): ReactElement => {
    const continuePhone: () => void = (): void => {
      if (plan.isRequired && phones.length === 0 && !plan.isBlocked) {
        setStepError(
          translator.translateText(MEMBER_ONBOARDING_COPY.phoneRequiredError) ||
            MEMBER_ONBOARDING_COPY.phoneRequiredError,
        );
        return;
      }

      setStepError("");
      saveRun({ [MemberOnboardingRunValue.PhoneConfirmed]: true });
      advanceAfterStep(MemberOnboardingStepKey.Phone, {
        isPhoneConfirmed: true,
      });
    };

    return (
      <div className="space-y-4">
        {renderModePill(plan)}
        <p className="text-sm text-gray-600">
          {translator.translateText(MEMBER_ONBOARDING_COPY.phoneHelp)}
        </p>

        <dl className="divide-y divide-gray-100 rounded-xl border border-gray-200 bg-white px-4">
          <div
            className="py-3.5 sm:grid sm:grid-cols-3 sm:gap-4"
            data-testid="member-onboarding-reach-email"
          >
            <dt className="text-sm font-medium text-gray-900">
              {translator.translateText(ON_CALL_SETUP_COPY.emailRow)}
            </dt>
            <dd className="mt-1 space-y-2 text-sm text-gray-700 sm:col-span-2 sm:mt-0">
              <div className="flex flex-wrap items-center gap-2">
                <span>
                  {emails.length > 0
                    ? describeMethods(emails)
                    : translator.translateText(ON_CALL_SETUP_COPY.emailNone)}
                </span>
                {emails.length > 0 ? (
                  <Pill
                    text={MEMBER_ONBOARDING_COPY.verifiedBadge}
                    tone={PillTone.Success}
                    size={PillSize.Small}
                    isDotHidden={true}
                  />
                ) : (
                  <></>
                )}
              </div>
              {cannotSendEmail(serverEmail) ||
              projectCanSend?.email === false ? (
                <p
                  className="text-sm text-amber-700"
                  data-testid="member-onboarding-no-email"
                >
                  {getBreakSentence(
                    makeWhoIsToldBreak({
                      kind: WhoIsToldBreakKind.ServerCannotSend,
                      fix: WhoIsToldFix.ServerSettings,
                      channel: WhoIsToldServerChannel.Email,
                    }),
                    translator,
                  )}
                </p>
              ) : (
                <></>
              )}
            </dd>
          </div>

          <div
            className="py-3.5 sm:grid sm:grid-cols-3 sm:gap-4"
            data-testid="member-onboarding-reach-phone"
          >
            <dt className="text-sm font-medium text-gray-900">
              {translator.translateText(ON_CALL_SETUP_COPY.phoneRow)}
            </dt>
            <dd className="mt-1 space-y-3 text-sm text-gray-700 sm:col-span-2 sm:mt-0">
              <div className="flex flex-wrap items-center gap-2">
                <span data-testid="member-onboarding-phone-value">
                  {phones.length > 0
                    ? describeMethods(phones)
                    : translator.translateText(ON_CALL_SETUP_COPY.phoneNone)}
                </span>
                {phones.length > 0 ? (
                  <Pill
                    text={MEMBER_ONBOARDING_COPY.verifiedBadge}
                    tone={PillTone.Success}
                    size={PillSize.Small}
                    isDotHidden={true}
                  />
                ) : (
                  <></>
                )}
              </div>

              {phones.length === 0 && hasPhoneWarning ? (
                <div
                  className="space-y-2 rounded-xl border border-amber-200 bg-amber-50 p-3.5"
                  data-testid="member-onboarding-phone-warnings"
                >
                  {hasNoTwilio ? (
                    <div data-testid="member-onboarding-no-twilio">
                      <p className="text-sm text-amber-800">
                        {translator.translateText(
                          serverEmail.isMasterAdmin
                            ? mobileAppOffer
                              ? ON_CALL_SETUP_COPY.serverNoTwilioForAdmin
                              : ON_CALL_SETUP_COPY.serverNoTwilioForAdminWithoutApp
                            : mobileAppOffer
                              ? ON_CALL_SETUP_COPY.serverNoTwilio
                              : ON_CALL_SETUP_COPY.serverNoTwilioWithoutApp,
                        )}
                      </p>
                      {serverEmail.isMasterAdmin ? (
                        <a
                          href={getAdminServerSetupUrl().toString()}
                          target="_blank"
                          rel="noopener noreferrer"
                          className={LINK_CLASS_NAME}
                        >
                          {translator.translateText(
                            ON_CALL_SETUP_COPY.setUpTwilio,
                          )}
                        </a>
                      ) : (
                        <></>
                      )}
                    </div>
                  ) : (
                    <></>
                  )}

                  {phoneOffBreaks.map((brk: WhoIsToldBreak) => {
                    return (
                      <p
                        key={`${brk.kind}-${brk.channel}`}
                        className="text-sm text-amber-800"
                      >
                        {getBreakSentence(brk, translator)}
                      </p>
                    );
                  })}

                  {channelsOff.length > 0 &&
                  !mayTurnOnPhone &&
                  isKnownNotToChangeProjectNotificationChannels(channelsOff) ? (
                    <p className="text-sm text-gray-700">
                      {translator.translateText(
                        getChannelGatedMethodList(
                          channelsOff[0] === ProjectNotificationChannel.SMS
                            ? ChannelGatedMethodList.SMS
                            : ChannelGatedMethodList.Call,
                        ).offSentence,
                      )}
                    </p>
                  ) : (
                    <></>
                  )}

                  {BILLING_ENABLED &&
                  hasLowPhoneBalance &&
                  phoneFacts.balanceInUSDCents !== null ? (
                    <p className="text-sm text-amber-800">
                      {translator.translateTemplate(
                        ON_CALL_SETUP_COPY.phoneBalance,
                        {
                          balance: formatUsdCents(phoneFacts.balanceInUSDCents),
                          floor: formatUsdCents(
                            PHONE_BALANCE_FLOOR_IN_USD_CENTS,
                          ),
                        },
                      )}
                    </p>
                  ) : (
                    <></>
                  )}

                  {mayTurnOnPhone ? (
                    <div className="pt-1">
                      <Button
                        title={ON_CALL_SETUP_COPY.turnOnSmsAndCalls}
                        buttonStyle={ButtonStyleType.NORMAL}
                        buttonSize={ButtonSize.Small}
                        isLoading={isSaving}
                        dataTestId="member-onboarding-turn-on-phone"
                        onClick={() => {
                          void turnOnPhone();
                        }}
                      />
                    </div>
                  ) : (
                    <></>
                  )}

                  {plan.isBlocked ? (
                    <p className="text-xs text-gray-700">
                      {translator.translateText(
                        MEMBER_ONBOARDING_COPY.phoneBlockedHint,
                      )}
                    </p>
                  ) : (
                    <></>
                  )}
                </div>
              ) : (
                <></>
              )}

              {!hasSmsNumber && canAddPhone(channelFacts) ? (
                <form
                  className="space-y-2.5"
                  onSubmit={(event: React.FormEvent) => {
                    event.preventDefault();
                    void sendSmsCode();
                  }}
                >
                  <label
                    htmlFor="member-onboarding-phone-input"
                    className="block text-sm font-medium text-gray-700"
                  >
                    {translator.translateText(ON_CALL_SETUP_COPY.phoneLabel)}
                  </label>
                  <div className="max-w-sm">
                    <Input
                      id="member-onboarding-phone-input"
                      value={phoneText}
                      placeholder="+15551234567"
                      inputMode="tel"
                      onChange={(value: string) => {
                        setPhoneText(value);
                        setPhoneError("");
                        setStepError("");
                      }}
                      error={phoneError || undefined}
                      disableSpellCheck={true}
                      dataTestId="member-onboarding-phone-input"
                    />
                  </div>
                  <div className={ACTIONS_CLASS_NAME}>
                    <Button
                      title={ON_CALL_SETUP_COPY.sendSmsCode}
                      type={ButtonType.Submit}
                      buttonStyle={ButtonStyleType.NORMAL}
                      isLoading={isSaving}
                      dataTestId="member-onboarding-send-code"
                    />
                  </div>
                </form>
              ) : (
                <></>
              )}
            </dd>
          </div>

          <div
            className="py-3.5 sm:grid sm:grid-cols-3 sm:gap-4"
            data-testid="member-onboarding-reach-push"
          >
            <dt className="text-sm font-medium text-gray-900">
              {translator.translateText(
                mobileAppOffer
                  ? ON_CALL_SETUP_COPY.pushRow
                  : ON_CALL_SETUP_COPY.pushRowWithoutApp,
              )}
            </dt>
            <dd className="mt-1 space-y-2.5 text-sm text-gray-700 sm:col-span-2 sm:mt-0">
              <div className="flex flex-wrap items-center gap-2">
                <span>
                  {pushes.length > 0
                    ? describeMethods(pushes)
                    : translator.translateText(ON_CALL_SETUP_COPY.pushNone)}
                </span>
                {pushes.length > 0 ? (
                  <Pill
                    text={MEMBER_ONBOARDING_COPY.verifiedBadge}
                    tone={PillTone.Success}
                    size={PillSize.Small}
                    isDotHidden={true}
                  />
                ) : (
                  <></>
                )}
              </div>

              {pushes.length === 0 ? (
                <div className="space-y-2">
                  {isPushTurnedOff ? (
                    <p className="text-sm text-amber-700">
                      {translator.translateText(
                        PUSH_NOTIFICATIONS_TURNED_OFF_NOTICE,
                      )}
                    </p>
                  ) : (
                    <>
                      <p className="text-sm text-gray-500">
                        {translator.translateText(
                          mobileAppOffer
                            ? ON_CALL_SETUP_COPY.pushHelp
                            : ON_CALL_SETUP_COPY.pushHelpWithoutApp,
                        )}
                      </p>
                      {browserPushProblem ? (
                        <p className="text-sm text-amber-700">
                          {translator.translateText(
                            getBrowserPushProblemMessage(
                              browserPushProblem,
                              mobileAppOffer !== null,
                            ),
                          )}
                        </p>
                      ) : (
                        <></>
                      )}
                      <div className={ACTIONS_CLASS_NAME}>
                        {!browserPushProblem ? (
                          <Button
                            title={ON_CALL_SETUP_COPY.useThisBrowser}
                            icon={IconProp.Bell}
                            buttonStyle={ButtonStyleType.NORMAL}
                            buttonSize={ButtonSize.Small}
                            isLoading={isRegisteringBrowser}
                            dataTestId="member-onboarding-use-browser"
                            onClick={() => {
                              void registerThisBrowser();
                            }}
                          />
                        ) : (
                          <></>
                        )}
                        {mobileAppOffer ? (
                          <Button
                            title={ON_CALL_SETUP_COPY.getTheApp}
                            icon={IconProp.DevicePhoneMobile}
                            buttonStyle={ButtonStyleType.NORMAL}
                            buttonSize={ButtonSize.Small}
                            ariaExpanded={isAppCodesOpen}
                            ariaControls="member-onboarding-app-codes"
                            dataTestId="member-onboarding-get-app"
                            onClick={() => {
                              setIsAppCodesOpen(!isAppCodesOpen);
                            }}
                          />
                        ) : (
                          <></>
                        )}
                      </div>
                      {browserPushError ? (
                        <p role="alert" className="text-sm text-red-600">
                          {browserPushError.problem ? (
                            translator.translateText(
                              getBrowserPushProblemMessage(
                                browserPushError.problem,
                                mobileAppOffer !== null,
                              ),
                            )
                          ) : (
                            <ErrorInSentence
                              message={browserPushError.message}
                              showWhereToLook={true}
                            />
                          )}
                        </p>
                      ) : (
                        <></>
                      )}
                      {isAppCodesOpen && mobileAppOffer ? (
                        <div
                          id="member-onboarding-app-codes"
                          className="space-y-2 pt-1"
                        >
                          <MobileAppCodes
                            dataTestId="member-onboarding-app-codes"
                            serverUrlDataTestId="member-onboarding-app-server-url"
                          />
                        </div>
                      ) : (
                        <></>
                      )}
                    </>
                  )}
                </div>
              ) : (
                <></>
              )}
            </dd>
          </div>
        </dl>

        {stepError ? (
          <p
            role="alert"
            className="text-sm text-red-600"
            data-testid="member-onboarding-phone-error"
          >
            <ErrorInSentence message={stepError} showWhereToLook={true} />
          </p>
        ) : (
          <></>
        )}

        <div className={ACTIONS_CLASS_NAME}>
          <Button
            title={
              plan.isRequired && plan.isBlocked
                ? MEMBER_ONBOARDING_COPY.continueWithoutPhone
                : MEMBER_ONBOARDING_COPY.continueButton
            }
            buttonStyle={ButtonStyleType.PRIMARY}
            dataTestId="member-onboarding-phone-continue"
            onClick={continuePhone}
          />
          {!plan.isRequired ? (
            <Button
              title={MEMBER_ONBOARDING_COPY.skipForNow}
              buttonStyle={ButtonStyleType.SECONDARY_LINK}
              dataTestId="member-onboarding-phone-skip"
              onClick={continuePhone}
            />
          ) : (
            <></>
          )}
        </div>
      </div>
    );
  };

  /*
   * STEP 2: CHAT WORKSPACE (SLACK / MICROSOFT TEAMS)
   */
  const startWorkspaceConnect: (
    workspaceType: MemberOnboardingWorkspaceType,
  ) => Promise<void> = async (
    workspaceType: MemberOnboardingWorkspaceType,
  ): Promise<void> => {
    setStepError("");
    setConnectingWorkspace(workspaceType);

    try {
      await MemberOnboardingApi.startWorkspaceSignIn(workspaceType);
    } catch (err) {
      setStepError(API.getFriendlyMessage(err));
      setConnectingWorkspace(null);
    }
  };

  const renderWorkspaceStepContent: (
    plan: MemberOnboardingStepPlan,
  ) => ReactElement = (plan: MemberOnboardingStepPlan): ReactElement => {
    const allConnected: boolean =
      areAllConfiguredWorkspacesConnected(workspaces);

    const continueWorkspace: () => void = (): void => {
      if (plan.isRequired && !allConnected && !plan.isBlocked) {
        setStepError(
          translator.translateText(
            MEMBER_ONBOARDING_COPY.workspaceRequiredError,
          ) || MEMBER_ONBOARDING_COPY.workspaceRequiredError,
        );
        return;
      }

      setStepError("");
      saveRun({ [MemberOnboardingRunValue.WorkspaceConfirmed]: true });
      advanceAfterStep(MemberOnboardingStepKey.Workspace, {
        isWorkspaceConfirmed: true,
      });
    };

    return (
      <div className="space-y-4">
        {renderModePill(plan)}
        <p className="text-sm text-gray-600">
          {translator.translateText(MEMBER_ONBOARDING_COPY.workspaceHelp)}
        </p>

        <div className="space-y-3">
          {workspaces.map((connection: MemberWorkspaceConnection) => {
            const isSlack: boolean =
              connection.workspaceType === WorkspaceType.Slack;
            const providerTitle: string = isSlack ? "Slack" : "Microsoft Teams";
            const connectLabel: string = isSlack
              ? MEMBER_ONBOARDING_COPY.workspaceConnectSlack
              : MEMBER_ONBOARDING_COPY.workspaceConnectTeams;

            return (
              <div
                key={connection.workspaceType}
                data-testid={`member-onboarding-workspace-${isSlack ? "slack" : "teams"}`}
                className="flex flex-wrap items-center justify-between gap-4 rounded-xl border border-gray-200 bg-white p-4"
              >
                <div className="flex min-w-0 items-center gap-3.5">
                  <span
                    aria-hidden="true"
                    className="flex h-10 w-10 flex-none items-center justify-center rounded-xl bg-gray-50 ring-1 ring-inset ring-gray-200"
                  >
                    <Icon
                      icon={isSlack ? IconProp.Slack : IconProp.MicrosoftTeams}
                      className="h-5 w-5 text-gray-700"
                    />
                  </span>
                  <div className="min-w-0">
                    <div className="flex flex-wrap items-center gap-2">
                      <p className="text-sm font-semibold text-gray-900">
                        {providerTitle}
                      </p>
                      <Pill
                        text={
                          connection.isUserConnected
                            ? MEMBER_ONBOARDING_COPY.connectedBadge
                            : MEMBER_ONBOARDING_COPY.notConnectedBadge
                        }
                        tone={
                          connection.isUserConnected
                            ? PillTone.Success
                            : PillTone.Neutral
                        }
                        size={PillSize.Small}
                        isDotHidden={true}
                      />
                    </div>
                    {connection.workspaceName ? (
                      <p className="mt-0.5 truncate text-xs text-gray-500">
                        {connection.workspaceName}
                      </p>
                    ) : (
                      <></>
                    )}
                    {!connection.isAppConfigured ? (
                      <p className="mt-1 text-xs text-amber-700">
                        {translator.translateText(
                          MEMBER_ONBOARDING_COPY.workspaceNotConfigured,
                        )}
                      </p>
                    ) : (
                      <></>
                    )}
                  </div>
                </div>

                {!connection.isUserConnected && connection.isAppConfigured ? (
                  <Button
                    title={connectLabel}
                    icon={isSlack ? IconProp.Slack : IconProp.MicrosoftTeams}
                    buttonStyle={ButtonStyleType.NORMAL}
                    isLoading={connectingWorkspace === connection.workspaceType}
                    dataTestId={`member-onboarding-connect-${isSlack ? "slack" : "teams"}`}
                    onClick={() => {
                      void startWorkspaceConnect(connection.workspaceType);
                    }}
                  />
                ) : (
                  <></>
                )}
              </div>
            );
          })}
        </div>

        {stepError ? (
          <p
            role="alert"
            className="text-sm text-red-600"
            data-testid="member-onboarding-workspace-error"
          >
            <ErrorInSentence message={stepError} showWhereToLook={true} />
          </p>
        ) : (
          <></>
        )}

        <div className={ACTIONS_CLASS_NAME}>
          {allConnected || plan.isBlocked ? (
            <Button
              title={MEMBER_ONBOARDING_COPY.continueButton}
              buttonStyle={ButtonStyleType.PRIMARY}
              dataTestId="member-onboarding-workspace-continue"
              onClick={continueWorkspace}
            />
          ) : (
            <></>
          )}
          {!plan.isRequired && !allConnected ? (
            <Button
              title={MEMBER_ONBOARDING_COPY.skipForNow}
              buttonStyle={ButtonStyleType.SECONDARY_LINK}
              dataTestId="member-onboarding-workspace-skip"
              onClick={continueWorkspace}
            />
          ) : (
            <></>
          )}
        </div>
      </div>
    );
  };

  /*
   * STEP 3: SEND YOURSELF A TEST PAGE
   */
  const sendSelfTestPage: () => Promise<void> = async (): Promise<void> => {
    if (!topSeverity) {
      return;
    }

    setTestSendError("");
    setIsSendingTest(true);

    try {
      const executionLogId: string = await OnCallTestPageApi.send({
        target: { kind: "self" },
        severity: {
          recordKind: topSeverity.recordKind,
          severityId: topSeverity.severityId,
        },
      });

      setTestResult(null);
      saveRun({
        [MemberOnboardingRunValue.TestExecutionLogId]: executionLogId,
        [MemberOnboardingRunValue.TestSkipped]: false,
      });
    } catch (err) {
      setTestSendError(API.getFriendlyMessage(err));
    } finally {
      setIsSendingTest(false);
    }
  };

  const executionLogId: string | null =
    typeof run[MemberOnboardingRunValue.TestExecutionLogId] === "string" &&
    (run[MemberOnboardingRunValue.TestExecutionLogId] as string)
      ? (run[MemberOnboardingRunValue.TestExecutionLogId] as string)
      : null;

  const renderTestPageStepContent: (
    plan: MemberOnboardingStepPlan,
  ) => ReactElement = (plan: MemberOnboardingStepPlan): ReactElement => {
    const isAcknowledged: boolean =
      testResult?.status === OnCallTestPageStatus.Acknowledged;
    const costSentence: string = testPreview
      ? describeTestPageCost(translator, testPreview.cost)
      : "";

    const skipTestPage: () => void = (): void => {
      setStepError("");
      saveRun({ [MemberOnboardingRunValue.TestSkipped]: true });
      advanceAfterStep(MemberOnboardingStepKey.TestPage, {
        isTestSkipped: true,
      });
    };

    return (
      <div className="space-y-4">
        {renderModePill(plan)}
        <p className="text-sm text-gray-600">
          {translator.translateText(MEMBER_ONBOARDING_COPY.testHelp)}
        </p>

        {!executionLogId ? (
          <div className="rounded-xl border border-gray-200 bg-gray-50/60 p-4">
            {isPreviewLoading ? (
              <InlineLoadingLine
                text={MEMBER_ONBOARDING_COPY.testPreviewLoading}
              />
            ) : previewError ? (
              <p className="text-sm text-amber-700">
                {translator.translateText(
                  MEMBER_ONBOARDING_COPY.testPreviewUnavailable,
                )}
              </p>
            ) : testPreview ? (
              <div className="space-y-2">
                <p className="text-xs font-semibold uppercase tracking-wide text-gray-500">
                  {translator.translateText(
                    MEMBER_ONBOARDING_COPY.testPreviewHeading,
                  )}
                </p>
                <PreviewLevel
                  level={testPreview}
                  showNames={false}
                  dataTestId="member-onboarding-test-preview"
                />
                {costSentence ? (
                  <p className="text-xs text-gray-500">{costSentence}</p>
                ) : (
                  <></>
                )}
                {testReachesNobody ? (
                  <div className="space-y-1.5 pt-1">
                    <p
                      className="text-sm text-amber-800"
                      data-testid="member-onboarding-test-reaches-nobody"
                    >
                      {translator.translateText(
                        MEMBER_ONBOARDING_COPY.testReachesNobody,
                      )}
                    </p>
                    <AppLink
                      to={routeOf(PageMap.USER_SETTINGS_ON_CALL_RULES)}
                      className={LINK_CLASS_NAME}
                    >
                      {translator.translateText(
                        MEMBER_ONBOARDING_COPY.nextHowToReachMe,
                      ) || MEMBER_ONBOARDING_COPY.nextHowToReachMe}
                    </AppLink>
                  </div>
                ) : (
                  <></>
                )}
              </div>
            ) : (
              <p className="text-sm text-gray-600">
                {translator.translateText(
                  MEMBER_ONBOARDING_COPY.testPreviewUnavailable,
                )}
              </p>
            )}
          </div>
        ) : (
          <div className="rounded-xl border border-gray-200 bg-white p-4">
            <TestPageResult
              executionLogId={executionLogId}
              onResult={(result: OnCallTestPageResult) => {
                setTestResult(result);

                if (result.status === OnCallTestPageStatus.Acknowledged) {
                  advanceAfterStep(MemberOnboardingStepKey.TestPage, {
                    testStatus: result.status,
                  });
                }
              }}
            />
          </div>
        )}

        {testSendError ? (
          <p
            role="alert"
            className="text-sm text-red-600"
            data-testid="member-onboarding-test-error"
          >
            <ErrorInSentence message={testSendError} showWhereToLook={true} />
          </p>
        ) : (
          <></>
        )}

        {plan.isRequired && executionLogId && !isAcknowledged ? (
          <p className="text-xs text-gray-500">
            {translator.translateText(MEMBER_ONBOARDING_COPY.testRequiredHint)}
          </p>
        ) : (
          <></>
        )}

        <div className={ACTIONS_CLASS_NAME}>
          {isAcknowledged ? (
            <Button
              title={MEMBER_ONBOARDING_COPY.continueButton}
              buttonStyle={ButtonStyleType.PRIMARY}
              dataTestId="member-onboarding-test-continue"
              onClick={() => {
                advanceAfterStep(MemberOnboardingStepKey.TestPage, {
                  testStatus: OnCallTestPageStatus.Acknowledged,
                });
              }}
            />
          ) : plan.isBlocked && plan.canSkip ? (
            <Button
              title={MEMBER_ONBOARDING_COPY.continueButton}
              buttonStyle={ButtonStyleType.PRIMARY}
              dataTestId="member-onboarding-test-skip"
              onClick={skipTestPage}
            />
          ) : topSeverity && !testReachesNobody ? (
            <Button
              title={
                executionLogId
                  ? MEMBER_ONBOARDING_COPY.testSendAnother
                  : MEMBER_ONBOARDING_COPY.testSendButton
              }
              icon={IconProp.BellRinging}
              buttonStyle={
                executionLogId
                  ? ButtonStyleType.NORMAL
                  : ButtonStyleType.PRIMARY
              }
              isLoading={isSendingTest}
              disabled={isPreviewLoading}
              dataTestId="member-onboarding-send-test-page"
              onClick={() => {
                void sendSelfTestPage();
              }}
            />
          ) : (
            <></>
          )}

          {!isAcknowledged &&
          plan.isBlocked &&
          plan.canSkip &&
          topSeverity &&
          !testReachesNobody ? (
            <Button
              title={
                executionLogId
                  ? MEMBER_ONBOARDING_COPY.testSendAnother
                  : MEMBER_ONBOARDING_COPY.testSendButton
              }
              icon={IconProp.BellRinging}
              buttonStyle={ButtonStyleType.NORMAL}
              isLoading={isSendingTest}
              disabled={isPreviewLoading}
              dataTestId="member-onboarding-send-test-page"
              onClick={() => {
                void sendSelfTestPage();
              }}
            />
          ) : (
            <></>
          )}

          {!isAcknowledged && !plan.isBlocked && plan.canSkip ? (
            <Button
              title={MEMBER_ONBOARDING_COPY.skipForNow}
              buttonStyle={ButtonStyleType.SECONDARY_LINK}
              dataTestId="member-onboarding-test-skip"
              onClick={skipTestPage}
            />
          ) : (
            <></>
          )}
        </div>
      </div>
    );
  };

  /*
   * STEP 4: CUSTOM TEAM INSTRUCTIONS
   */
  const renderCustomInstructionsStepContent: (
    plan: MemberOnboardingStepPlan,
  ) => ReactElement = (plan: MemberOnboardingStepPlan): ReactElement => {
    const acknowledge: () => void = (): void => {
      saveRun({
        [MemberOnboardingRunValue.CustomInstructionsAcknowledged]: true,
      });
      advanceAfterStep(MemberOnboardingStepKey.CustomInstructions, {
        isCustomInstructionsAcknowledged: true,
      });
    };

    return (
      <div className="space-y-4">
        {renderModePill(plan)}
        <div
          className="rounded-xl border border-gray-200 bg-gray-50/50 p-5"
          data-testid="member-onboarding-custom-instructions-body"
        >
          <MarkdownViewer text={answer.config.customInstructionsMarkdown} />
        </div>

        <div className={ACTIONS_CLASS_NAME}>
          <Button
            title={MEMBER_ONBOARDING_COPY.customAcknowledgeButton}
            icon={IconProp.Check}
            buttonStyle={ButtonStyleType.PRIMARY}
            dataTestId="member-onboarding-custom-acknowledge"
            onClick={acknowledge}
          />
          {!plan.isRequired ? (
            <Button
              title={MEMBER_ONBOARDING_COPY.skipForNow}
              buttonStyle={ButtonStyleType.SECONDARY_LINK}
              dataTestId="member-onboarding-custom-skip"
              onClick={acknowledge}
            />
          ) : (
            <></>
          )}
        </div>
      </div>
    );
  };

  /*
   * FRAME STEPS
   */
  const frameSteps: Array<GuidedSetupFrameStep> = progress.steps.map(
    (plan: MemberOnboardingStepPlan): GuidedSetupFrameStep => {
      if (plan.key === MemberOnboardingStepKey.Phone) {
        const doneLine: string =
          phones.length > 0
            ? describeMethods(phones)
            : plan.isBlocked
              ? translator.translateText(
                  MEMBER_ONBOARDING_COPY.phoneContinuedWithoutPhone,
                ) || MEMBER_ONBOARDING_COPY.phoneContinuedWithoutPhone
              : translator.translateText(
                  MEMBER_ONBOARDING_COPY.phoneSkippedDone,
                ) || MEMBER_ONBOARDING_COPY.phoneSkippedDone;

        return {
          key: plan.key,
          isDone: plan.isDone,
          title: MEMBER_ONBOARDING_COPY.phoneTitle,
          description: MEMBER_ONBOARDING_COPY.phoneDescription,
          outcome: MEMBER_ONBOARDING_COPY.phoneOutcome,
          doneLine: doneLine,
          content: renderPhoneStepContent(plan),
        };
      }

      if (plan.key === MemberOnboardingStepKey.Workspace) {
        const connectedNames: Array<string> = workspaces
          .filter((connection: MemberWorkspaceConnection): boolean => {
            return connection.isUserConnected;
          })
          .map((connection: MemberWorkspaceConnection): string => {
            return connection.workspaceType === WorkspaceType.Slack
              ? "Slack"
              : "Microsoft Teams";
          });

        const doneLine: string =
          connectedNames.length > 0
            ? joinList(connectedNames)
            : translator.translateText(
                MEMBER_ONBOARDING_COPY.workspaceSkippedDone,
              ) || MEMBER_ONBOARDING_COPY.workspaceSkippedDone;

        return {
          key: plan.key,
          isDone: plan.isDone,
          title: MEMBER_ONBOARDING_COPY.workspaceTitle,
          description: MEMBER_ONBOARDING_COPY.workspaceDescription,
          outcome: MEMBER_ONBOARDING_COPY.workspaceOutcome,
          doneLine: doneLine,
          content: renderWorkspaceStepContent(plan),
        };
      }

      if (plan.key === MemberOnboardingStepKey.TestPage) {
        const doneLine: string =
          testResult?.status === OnCallTestPageStatus.Acknowledged
            ? translator.translateText(
                MEMBER_ONBOARDING_COPY.testAcknowledgedDone,
              ) || MEMBER_ONBOARDING_COPY.testAcknowledgedDone
            : translator.translateText(
                MEMBER_ONBOARDING_COPY.testSkippedDone,
              ) || MEMBER_ONBOARDING_COPY.testSkippedDone;

        return {
          key: plan.key,
          isDone: plan.isDone,
          title: MEMBER_ONBOARDING_COPY.testTitle,
          description: MEMBER_ONBOARDING_COPY.testDescription,
          outcome: MEMBER_ONBOARDING_COPY.testOutcome,
          doneLine: doneLine,
          content: renderTestPageStepContent(plan),
        };
      }

      const customHeading: string =
        answer.config.customInstructionsTitle.trim() ||
        MEMBER_ONBOARDING_COPY.customTitleFallback;

      return {
        key: plan.key,
        isDone: plan.isDone,
        title: customHeading,
        description: MEMBER_ONBOARDING_COPY.customDescription,
        outcome: MEMBER_ONBOARDING_COPY.customOutcome,
        doneLine:
          translator.translateText(
            MEMBER_ONBOARDING_COPY.customAcknowledgedDone,
          ) || MEMBER_ONBOARDING_COPY.customAcknowledgedDone,
        content: renderCustomInstructionsStepContent(plan),
      };
    },
  );

  /*
   * COMPLETION SUMMARY
   */
  const allVerifiedMethods: Array<ReachMethod> = [
    ...emails,
    ...phones,
    ...pushes,
  ];
  const connectedWorkspaceNames: Array<string> = workspaces
    .filter((connection: MemberWorkspaceConnection): boolean => {
      return connection.isUserConnected;
    })
    .map((connection: MemberWorkspaceConnection): string => {
      return connection.workspaceType === WorkspaceType.Slack
        ? "Slack"
        : "Microsoft Teams";
    });

  const summaryRows: Array<GuidedSetupSummaryDetailRow> = [
    {
      key: "reach",
      label:
        translator.translateText(MEMBER_ONBOARDING_COPY.summaryReachRow) ||
        MEMBER_ONBOARDING_COPY.summaryReachRow,
      value:
        allVerifiedMethods.length > 0
          ? describeMethods(allVerifiedMethods)
          : translator.translateText(MEMBER_ONBOARDING_COPY.summaryNoMethods) ||
            MEMBER_ONBOARDING_COPY.summaryNoMethods,
      dataTestId: "member-onboarding-summary-reach",
    },
  ];

  if (workspaces.length > 0) {
    summaryRows.push({
      key: "workspace",
      label:
        translator.translateText(MEMBER_ONBOARDING_COPY.summaryWorkspaceRow) ||
        MEMBER_ONBOARDING_COPY.summaryWorkspaceRow,
      value:
        connectedWorkspaceNames.length > 0
          ? joinList(connectedWorkspaceNames)
          : translator.translateText(
              MEMBER_ONBOARDING_COPY.summaryNoneConnected,
            ) || MEMBER_ONBOARDING_COPY.summaryNoneConnected,
      dataTestId: "member-onboarding-summary-workspace",
    });
  }

  summaryRows.push({
    key: "test",
    label:
      translator.translateText(MEMBER_ONBOARDING_COPY.summaryTestRow) ||
      MEMBER_ONBOARDING_COPY.summaryTestRow,
    value:
      testResult?.status === OnCallTestPageStatus.Acknowledged
        ? translator.translateText(MEMBER_ONBOARDING_COPY.summaryTested) ||
          MEMBER_ONBOARDING_COPY.summaryTested
        : translator.translateText(MEMBER_ONBOARDING_COPY.summaryNotTested) ||
          MEMBER_ONBOARDING_COPY.summaryNotTested,
    dataTestId: "member-onboarding-summary-test",
  });

  if (answer.config.customInstructionsMarkdown.trim().length > 0) {
    summaryRows.push({
      key: "instructions",
      label:
        translator.translateText(
          MEMBER_ONBOARDING_COPY.summaryInstructionsRow,
        ) || MEMBER_ONBOARDING_COPY.summaryInstructionsRow,
      value:
        run[MemberOnboardingRunValue.CustomInstructionsAcknowledged] === true
          ? translator.translateText(
              MEMBER_ONBOARDING_COPY.summaryInstructionsRead,
            ) || MEMBER_ONBOARDING_COPY.summaryInstructionsRead
          : translator.translateText(
              MEMBER_ONBOARDING_COPY.summaryInstructionsSkipped,
            ) || MEMBER_ONBOARDING_COPY.summaryInstructionsSkipped,
      dataTestId: "member-onboarding-summary-instructions",
    });
  }

  const nextLinks: Array<GuidedSetupSummaryNextLink> = [
    {
      key: "how-to-reach-me",
      label:
        translator.translateText(MEMBER_ONBOARDING_COPY.nextHowToReachMe) ||
        MEMBER_ONBOARDING_COPY.nextHowToReachMe,
      to: routeOf(PageMap.USER_SETTINGS_ON_CALL_RULES),
      dataTestId: "member-onboarding-next-how-to-reach-me",
    },
    {
      key: "setup-checklist",
      label:
        translator.translateText(MEMBER_ONBOARDING_COPY.nextSetupChecklist) ||
        MEMBER_ONBOARDING_COPY.nextSetupChecklist,
      to: routeOf(PageMap.USER_SETTINGS_SETUP),
      dataTestId: "member-onboarding-next-setup-checklist",
    },
    {
      key: "notification-methods",
      label:
        translator.translateText(
          MEMBER_ONBOARDING_COPY.nextNotificationMethods,
        ) || MEMBER_ONBOARDING_COPY.nextNotificationMethods,
      to: routeOf(PageMap.USER_SETTINGS_NOTIFICATION_METHODS),
      dataTestId: "member-onboarding-next-notification-methods",
    },
    {
      key: "calendar-feed",
      label:
        translator.translateText(MEMBER_ONBOARDING_COPY.nextCalendarFeed) ||
        MEMBER_ONBOARDING_COPY.nextCalendarFeed,
      to: routeOf(PageMap.USER_SETTINGS_ON_CALL_CALENDAR_FEED),
      dataTestId: "member-onboarding-next-calendar-feed",
    },
  ];

  const handleRestart: () => void = (): void => {
    hasMarkedCompletedRef.current = false;
    store.forget();
    setRun({});
    setTestResult(null);
    setStepError("");
    setOpenStepKey(frameSteps[0]?.key || null);
  };

  const summary: ReactElement = (
    <GuidedSetupSummaryCard
      title={
        translator.translateText(MEMBER_ONBOARDING_COPY.summaryTitle) ||
        MEMBER_ONBOARDING_COPY.summaryTitle
      }
      titleDataTestId="member-onboarding-summary-title"
      rows={summaryRows}
      nextTitle={
        translator.translateText(MEMBER_ONBOARDING_COPY.summaryNextTitle) ||
        MEMBER_ONBOARDING_COPY.summaryNextTitle
      }
      nextLinks={nextLinks}
      actions={
        <>
          <Button
            title={MEMBER_ONBOARDING_COPY.goToHome}
            buttonStyle={ButtonStyleType.PRIMARY}
            dataTestId="member-onboarding-go-home"
            onClick={() => {
              Navigation.navigate(routeOf(PageMap.HOME));
            }}
          />
          {frameSteps.length > 0 ? (
            <Button
              title={MEMBER_ONBOARDING_COPY.runAgain}
              buttonStyle={ButtonStyleType.NORMAL}
              dataTestId="member-onboarding-run-again"
              onClick={handleRestart}
            />
          ) : (
            <></>
          )}
        </>
      }
    />
  );

  return (
    <div data-testid="member-onboarding-guided-setup">
      <ConnectCallbackNotice state={connectCallback} />

      <GuidedSetupFrame
        setup={MEMBER_ONBOARDING_SETUP}
        steps={frameSteps}
        openStepKey={openStepKey}
        onOpenStep={(key: string) => {
          setStepError("");
          setOpenStepKey(key);
        }}
        summary={summary}
        isFinished={progress.isAllDone && openStepKey === null}
        minutes={progress.estimatedMinutes}
        runSync={runSync}
        onRetryRunSync={() => {
          store.retry();
        }}
      />

      {verifying ? (
        <VerificationCodeModal
          channel={VerificationCodeChannel.SMS}
          itemId={verifying.id}
          destination={verifying.phone}
          onClose={() => {
            setVerifying(null);
          }}
          onVerified={() => {
            const verifiedPhone: string = verifying.phone;
            setVerifying(null);
            void onPhoneVerified(verifiedPhone);
          }}
        />
      ) : (
        <></>
      )}
    </div>
  );
};

export default MemberOnboardingGuidedSetup;
