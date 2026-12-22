import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import * as React from "react";
import { MemoryRouter } from "react-router-dom";
import getJestMockFunction, { MockFunction } from "../../MockType";
import {
  MemberOnboardingAnswer,
  MemberOnboardingConfig,
  MemberOnboardingStepMode,
  getDefaultMemberOnboardingConfig,
  getEmptyMemberOnboardingUserState,
} from "../../../Types/MemberOnboarding/MemberOnboarding";
import ObjectID from "../../../Types/ObjectID";
import { OnCallPageChannel } from "../../../Types/OnCallDutyPolicy/OnCallPageChannel";
import {
  OnCallTestPageKind,
  OnCallTestPagePreview,
  OnCallTestPageRecordKind,
  OnCallTestPageResult,
  OnCallTestPageStatus,
} from "../../../Types/OnCallDutyPolicy/OnCallTestPage";
import WorkspaceType from "../../../Types/Workspace/WorkspaceType";

const PROJECT_ID: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const USER_ID: string = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";

const getAnswerMock: MockFunction = getJestMockFunction();
const markCompletedMock: MockFunction = getJestMockFunction();
const markDeferredMock: MockFunction = getJestMockFunction();
const loadWorkspaceConnectionsMock: MockFunction = getJestMockFunction();
const startWorkspaceSignInMock: MockFunction = getJestMockFunction();
const loadMyReachMock: MockFunction = getJestMockFunction();
const loadProjectPhoneFactsMock: MockFunction = getJestMockFunction();
const addSmsNumberMock: MockFunction = getJestMockFunction();
const addCallNumberMock: MockFunction = getJestMockFunction();
const loadSeverityOptionsMock: MockFunction = getJestMockFunction();
const previewTestPageMock: MockFunction = getJestMockFunction();
const sendTestPageMock: MockFunction = getJestMockFunction();
const getResultTestPageMock: MockFunction = getJestMockFunction();
const navigateMock: MockFunction = getJestMockFunction();

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/GuidedSetup/MemberOnboarding/MemberOnboardingApi",
  () => {
    return {
      __esModule: true,
      consumeLastOnboardingOAuthProvider: () => {
        return null;
      },
      default: {
        getAnswer: (...args: Array<unknown>) => {
          return getAnswerMock(...args);
        },
        markCompleted: (...args: Array<unknown>) => {
          return markCompletedMock(...args);
        },
        markDeferred: (...args: Array<unknown>) => {
          return markDeferredMock(...args);
        },
        loadWorkspaceConnections: (...args: Array<unknown>) => {
          return loadWorkspaceConnectionsMock(...args);
        },
        startWorkspaceSignIn: (...args: Array<unknown>) => {
          return startWorkspaceSignInMock(...args);
        },
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/GuidedSetup/OnCall/OnCallSetupApi",
  () => {
    return {
      __esModule: true,
      default: {
        loadMyReach: (...args: Array<unknown>) => {
          return loadMyReachMock(...args);
        },
        loadProjectPhoneFacts: (...args: Array<unknown>) => {
          return loadProjectPhoneFactsMock(...args);
        },
        addSmsNumber: (...args: Array<unknown>) => {
          return addSmsNumberMock(...args);
        },
        addCallNumber: (...args: Array<unknown>) => {
          return addCallNumberMock(...args);
        },
        turnOnPhoneChannels: jest.fn(),
        registerThisBrowser: jest.fn(),
        getBrowserPushProblem: () => {
          return null;
        },
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/OnCallTestPage/OnCallTestPageSeverities",
  () => {
    return {
      __esModule: true,
      loadSeverityOptions: (...args: Array<unknown>) => {
        return loadSeverityOptionsMock(...args);
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/OnCallTestPage/OnCallTestPageApi",
  () => {
    return {
      __esModule: true,
      default: {
        preview: (...args: Array<unknown>) => {
          return previewTestPageMock(...args);
        },
        send: (...args: Array<unknown>) => {
          return sendTestPageMock(...args);
        },
        getResult: (...args: Array<unknown>) => {
          return getResultTestPageMock(...args);
        },
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/NotificationMethods/VerificationCodeModal",
  () => {
    return {
      __esModule: true,
      default: (props: {
        destination: string;
        onVerified: (result: Record<string, unknown>) => void;
        onClose: () => void;
      }): React.ReactElement => {
        return (
          <div data-testid="mock-verification-modal">
            <span>{props.destination}</span>
            <button
              type="button"
              data-testid="mock-verify-now"
              onClick={() => {
                props.onVerified({});
              }}
            >
              Verify now
            </button>
          </div>
        );
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/GuidedSetup/GuidedSetupRunApi",
  () => {
    return {
      __esModule: true,
      default: {
        read: jest.fn().mockResolvedValue(null as never),
        save: jest.fn().mockResolvedValue(null as never),
        forget: jest.fn().mockResolvedValue(undefined as never),
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Feedback/SetupFeedback",
  () => {
    return {
      __esModule: true,
      default: (): React.ReactElement => {
        return <></>;
      },
    };
  },
);

jest.mock("../../../UI/Components/Markdown.tsx/LazyMarkdownViewer", () => {
  return {
    __esModule: true,
    default: (props: { text: string }): React.ReactElement => {
      return <div data-testid="mock-markdown-viewer">{props.text}</div>;
    },
  };
});

jest.mock("../../../UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: () => {
        return new ObjectID(PROJECT_ID);
      },
      getCurrentProject: () => {
        return { id: new ObjectID(PROJECT_ID), name: "Acme" };
      },
    },
  };
});

jest.mock("../../../UI/Utils/User", () => {
  return {
    __esModule: true,
    default: {
      getUserId: () => {
        return new ObjectID(USER_ID);
      },
      isMasterAdmin: () => {
        return false;
      },
    },
  };
});

jest.mock("../../../UI/Utils/Navigation", () => {
  return {
    __esModule: true,
    default: {
      navigate: (...args: Array<unknown>) => {
        return navigateMock(...args);
      },
      getQueryStringByName: () => {
        return null;
      },
      setQueryString: jest.fn(),
      getBreadcrumbRoute: () => {
        return {
          toString: () => {
            return `/dashboard/${PROJECT_ID}/home`;
          },
        };
      },
      getCurrentPath: () => {
        return {
          toString: () => {
            return `/dashboard/${PROJECT_ID}/user-settings/onboarding`;
          },
        };
      },
      getCurrentRoute: () => {
        return {
          toString: () => {
            return `/dashboard/${PROJECT_ID}/user-settings/onboarding`;
          },
        };
      },
    },
  };
});

jest.mock("../../../UI/Utils/ServerSending", () => {
  return {
    __esModule: true,
    useProjectCanSend: () => {
      return { email: true, sms: true, call: true };
    },
    useServerSendingStatus: () => {
      return null;
    },
  };
});

jest.mock("../../../UI/Utils/HelpAndSupport", () => {
  return {
    __esModule: true,
    useHelpAndSupport: () => {
      return {
        mobileApp: {
          choice: "oneuptime",
          value: "",
        },
      };
    },
  };
});

jest.mock("../../../../App/FeatureSet/Dashboard/src/Utils/ServerEmail", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "../../../../App/FeatureSet/Dashboard/src/Utils/ServerEmail",
  ) as Record<string, unknown>;
  return {
    ...actual,
    __esModule: true,
    useServerEmail: () => {
      return { isMasterAdmin: false, status: "ready" };
    },
    cannotSendEmail: () => {
      return false;
    },
    getAdminServerSetupUrl: () => {
      return {
        toString: () => {
          return "http://localhost/admin";
        },
      };
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Utils/PushNotificationsTurnedOff",
  () => {
    return {
      __esModule: true,
      usePushNotificationsTurnedOff: () => {
        return false;
      },
    };
  },
);

jest.mock("../../../../App/FeatureSet/Dashboard/src/Utils/UseAiOffered", () => {
  return {
    __esModule: true,
    default: () => {
      return false;
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Utils/ProjectProducts/UseProjectProducts",
  () => {
    return {
      __esModule: true,
      useIsProductOffOnServer: () => {
        return false;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/NotificationMethods/ProjectNotificationChannels",
  () => {
    return {
      __esModule: true,
      canChangeProjectNotificationChannels: () => {
        return false;
      },
      isKnownNotToChangeProjectNotificationChannels: () => {
        return true;
      },
    };
  },
);

import MemberOnboardingGuidedSetup from "../../../../App/FeatureSet/Dashboard/src/Components/GuidedSetup/MemberOnboarding/MemberOnboardingGuidedSetup";
import UserSettingsGuidedOnboarding from "../../../../App/FeatureSet/Dashboard/src/Pages/UserSettings/GuidedOnboarding";
import Route from "../../../Types/API/Route";

const samplePreview: OnCallTestPagePreview = {
  kind: OnCallTestPageKind.Self,
  people: [
    {
      userId: USER_ID,
      userName: "Alex Responder",
      hasNoRule: false,
      isOptedOut: false,
      methods: [
        {
          channel: OnCallPageChannel.Email,
          address: "alex@example.com",
          isVerified: true,
          canAcknowledge: true,
          notifyAfterMinutes: 0,
        },
        {
          channel: OnCallPageChannel.SMS,
          address: "+15551234567",
          isVerified: true,
          canAcknowledge: true,
          notifyAfterMinutes: 0,
        },
      ],
      warnings: [],
      warningCodes: [],
    },
  ],
  notPaged: [],
  cost: {
    isPaid: false,
    smsCount: 1,
    callCount: 0,
    whatsAppCount: 0,
    telegramCount: 0,
  },
};

const acknowledgedResult: OnCallTestPageResult = {
  executionLogId: "test-exec-1",
  kind: OnCallTestPageKind.Self,
  recordKind: OnCallTestPageRecordKind.Incident,
  severityName: "Critical",
  walksEscalation: false,
  status: OnCallTestPageStatus.Acknowledged,
  statusMessage: "Acknowledged",
  startedAt: "2026-12-01T12:00:00.000Z",
  endsAt: "2026-12-01T12:15:00.000Z",
  acknowledgedByName: "Alex Responder",
  acknowledgedChannel: OnCallPageChannel.SMS,
  acknowledgedAfterSeconds: 8,
  steps: [],
};

function createAnswer(
  overrides: Partial<MemberOnboardingAnswer["config"]> = {},
  extra: Partial<MemberOnboardingAnswer> = {},
): MemberOnboardingAnswer {
  const config: MemberOnboardingConfig = {
    ...getDefaultMemberOnboardingConfig(),
    ...overrides,
  };
  return {
    config: config,
    effectivePhoneStepMode: config.phoneStepMode,
    isRequirePhoneForOnCallOn: false,
    userState: getEmptyMemberOnboardingUserState(),
    shouldAutoOpen: false,
    canEditConfig: false,
    ...extra,
  };
}

describe("MemberOnboardingGuidedSetup", () => {
  beforeEach(() => {
    jest.clearAllMocks();
    window.localStorage.clear();

    loadProjectPhoneFactsMock.mockResolvedValue({
      isSmsOn: true,
      isCallOn: true,
      balanceInUSDCents: 500,
    });
    loadWorkspaceConnectionsMock.mockResolvedValue([]);
    loadSeverityOptionsMock.mockResolvedValue([
      {
        value: "Incident:sev-1",
        recordKind: OnCallTestPageRecordKind.Incident,
        severityId: "sev-1",
        severityName: "Critical",
      },
    ]);
    previewTestPageMock.mockResolvedValue(samplePreview);
    sendTestPageMock.mockResolvedValue("test-exec-1");
    getResultTestPageMock.mockResolvedValue(acknowledgedResult);
    markCompletedMock.mockResolvedValue({
      completedAt: "2026-12-01T12:05:00.000Z",
      deferredAt: null,
    });
    markDeferredMock.mockResolvedValue({
      completedAt: null,
      deferredAt: "2026-12-01T12:05:00.000Z",
    });
  });

  afterEach(() => {
    cleanup();
  });

  test("enforces required phone step, verifies SMS + auto-adds Call, sends test page, reads custom instructions, and marks complete", async () => {
    getAnswerMock.mockResolvedValue(
      createAnswer({
        phoneStepMode: MemberOnboardingStepMode.Required,
        workspaceStepMode: MemberOnboardingStepMode.Off,
        testPageStepMode: MemberOnboardingStepMode.Required,
        customInstructionsStepMode: MemberOnboardingStepMode.Required,
        customInstructionsTitle: "Acme SRE Handbook",
        customInstructionsMarkdown:
          "Read our [runbook](https://wiki.acme.example/oncall)",
      }),
    );

    loadMyReachMock.mockResolvedValueOnce({
      isReachable: true,
      methods: [
        {
          methodType: "Email",
          maskedIdentifier: "a•••@example.com",
          isVerified: true,
        },
      ],
    });

    addSmsNumberMock.mockResolvedValue({ id: "sms-1", isVerified: false });
    addCallNumberMock.mockResolvedValue({ id: "call-1", isVerified: true });

    render(
      <MemoryRouter>
        <MemberOnboardingGuidedSetup />
      </MemoryRouter>,
    );

    // Step 1 opens with Required badge and no Skip button
    expect(
      await screen.findByTestId("member-onboarding-step-phone-mode"),
    ).toHaveTextContent("Required");
    expect(
      screen.queryByTestId("member-onboarding-phone-skip"),
    ).not.toBeInTheDocument();

    // Clicking Continue before verifying phone shows validation error
    fireEvent.click(screen.getByTestId("member-onboarding-phone-continue"));
    expect(
      screen.getByTestId("member-onboarding-phone-error"),
    ).toHaveTextContent("Add and verify a phone number to complete this step.");

    // Add phone -> verification modal -> verify -> auto-adds Call number
    loadMyReachMock.mockResolvedValueOnce({
      isReachable: true,
      methods: [
        {
          methodType: "Email",
          maskedIdentifier: "a•••@example.com",
          isVerified: true,
        },
        {
          methodType: "SMS",
          maskedIdentifier: "•••4567",
          isVerified: true,
        },
        {
          methodType: "Call",
          maskedIdentifier: "•••4567",
          isVerified: true,
        },
      ],
    });

    fireEvent.change(screen.getByTestId("member-onboarding-phone-input"), {
      target: { value: "+15551234567" },
    });
    fireEvent.click(screen.getByTestId("member-onboarding-send-code"));

    expect(
      await screen.findByTestId("mock-verification-modal"),
    ).toHaveTextContent("+15551234567");
    fireEvent.click(screen.getByTestId("mock-verify-now"));

    await waitFor(() => {
      expect(addCallNumberMock).toHaveBeenCalledWith("+15551234567");
      expect(
        screen.getByTestId("member-onboarding-phone-value"),
      ).toHaveTextContent("4567");
    });

    // Continue from Step 1 -> opens Test Page step and loads preview
    fireEvent.click(screen.getByTestId("member-onboarding-phone-continue"));

    expect(
      await screen.findByTestId("member-onboarding-test-preview"),
    ).toBeInTheDocument();
    const sendButton: HTMLElement = screen.getByTestId(
      "member-onboarding-send-test-page",
    );
    await waitFor(() => {
      expect(sendButton).not.toBeDisabled();
    });
    fireEvent.click(sendButton);

    await waitFor(() => {
      expect(sendTestPageMock).toHaveBeenCalledTimes(1);
    });

    // Once acknowledged, advances to Custom Instructions step
    expect(
      await screen.findByTestId("member-onboarding-custom-instructions-body"),
    ).toHaveTextContent("Read our [runbook](https://wiki.acme.example/oncall)");

    fireEvent.click(screen.getByTestId("member-onboarding-custom-acknowledge"));

    // Completion summary appears and marks onboarding completed on server
    expect(
      await screen.findByTestId("member-onboarding-summary-title"),
    ).toHaveTextContent("You're all set");

    await waitFor(() => {
      expect(markCompletedMock).toHaveBeenCalledTimes(1);
    });
  });

  test("shows connected Slack workspace and starts OAuth via MemberOnboardingApi", async () => {
    getAnswerMock.mockResolvedValue(
      createAnswer({
        phoneStepMode: MemberOnboardingStepMode.Off,
        workspaceStepMode: MemberOnboardingStepMode.Optional,
        testPageStepMode: MemberOnboardingStepMode.Off,
      }),
    );

    loadMyReachMock.mockResolvedValue({ isReachable: true, methods: [] });
    loadWorkspaceConnectionsMock.mockResolvedValue([
      {
        workspaceType: WorkspaceType.Slack,
        isProjectConnected: true,
        isUserConnected: false,
        workspaceName: "Acme Slack",
        isAppConfigured: true,
      },
    ]);
    startWorkspaceSignInMock.mockResolvedValue(undefined);

    render(
      <MemoryRouter>
        <MemberOnboardingGuidedSetup />
      </MemoryRouter>,
    );

    expect(
      await screen.findByTestId("member-onboarding-workspace-slack"),
    ).toHaveTextContent("Acme Slack");

    fireEvent.click(screen.getByTestId("member-onboarding-connect-slack"));

    await waitFor(() => {
      expect(startWorkspaceSignInMock).toHaveBeenCalledWith(
        WorkspaceType.Slack,
      );
    });
  });

  test("does not deadlock required phone step when SMS is turned off on the project", async () => {
    getAnswerMock.mockResolvedValue(
      createAnswer({
        phoneStepMode: MemberOnboardingStepMode.Required,
        workspaceStepMode: MemberOnboardingStepMode.Off,
        testPageStepMode: MemberOnboardingStepMode.Off,
      }),
    );
    loadMyReachMock.mockResolvedValue({ isReachable: true, methods: [] });
    loadProjectPhoneFactsMock.mockResolvedValue({
      isSmsOn: false,
      isCallOn: false,
      balanceInUSDCents: 500,
    });

    render(
      <MemoryRouter>
        <MemberOnboardingGuidedSetup />
      </MemoryRouter>,
    );

    expect(
      await screen.findByTestId("member-onboarding-phone-warnings"),
    ).toBeInTheDocument();

    const continueButton: HTMLElement = screen.getByTestId(
      "member-onboarding-phone-continue",
    );
    expect(continueButton).toHaveTextContent("Continue without phone for now");
    fireEvent.click(continueButton);

    expect(
      await screen.findByTestId("member-onboarding-summary-title"),
    ).toHaveTextContent("You're all set");
  });

  test("Finish later header button records deferral and navigates to Home", async () => {
    getAnswerMock.mockResolvedValue(
      createAnswer({
        phoneStepMode: MemberOnboardingStepMode.Required,
      }),
    );
    loadMyReachMock.mockResolvedValue({ isReachable: true, methods: [] });

    render(
      <MemoryRouter>
        <UserSettingsGuidedOnboarding
          pageRoute={
            new Route(`/dashboard/${PROJECT_ID}/user-settings/onboarding`)
          }
          currentProject={null}
          hasPaymentMethod={false}
        />
      </MemoryRouter>,
    );

    fireEvent.click(
      await screen.findByTestId("member-onboarding-finish-later"),
    );

    await waitFor(() => {
      expect(markDeferredMock).toHaveBeenCalledTimes(1);
      expect(navigateMock).toHaveBeenCalledTimes(1);
    });
  });
});
