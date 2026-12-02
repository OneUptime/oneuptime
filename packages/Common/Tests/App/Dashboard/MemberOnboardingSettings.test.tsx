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

const PROJECT_ID: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";

const getAnswerMock: MockFunction = getJestMockFunction();
const updateConfigMock: MockFunction = getJestMockFunction();
const navigateMock: MockFunction = getJestMockFunction();
const toastSuccessMock: MockFunction = getJestMockFunction();

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/GuidedSetup/MemberOnboarding/MemberOnboardingApi",
  () => {
    return {
      __esModule: true,
      default: {
        getAnswer: (...args: Array<unknown>) => {
          return getAnswerMock(...args);
        },
        updateConfig: (...args: Array<unknown>) => {
          return updateConfigMock(...args);
        },
      },
    };
  },
);

jest.mock("../../../UI/Components/Markdown.tsx/LazyMarkdownViewer", () => {
  return {
    __esModule: true,
    default: (props: { text: string }): React.ReactElement => {
      return <div data-testid="mock-markdown-preview">{props.text}</div>;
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
    },
  };
});

jest.mock("../../../UI/Utils/Toast", () => {
  return {
    __esModule: true,
    default: {
      success: (...args: Array<unknown>) => {
        return toastSuccessMock(...args);
      },
    },
  };
});

import MemberOnboardingSettings from "../../../../App/FeatureSet/Dashboard/src/Components/MemberOnboarding/MemberOnboardingSettings";

function createAnswer(
  configOverrides: Partial<MemberOnboardingConfig> = {},
  extra: Partial<MemberOnboardingAnswer> = {},
): MemberOnboardingAnswer {
  const config: MemberOnboardingConfig = {
    ...getDefaultMemberOnboardingConfig(),
    ...configOverrides,
  };

  return {
    config: config,
    effectivePhoneStepMode: config.phoneStepMode,
    isRequirePhoneForOnCallOn: false,
    userState: getEmptyMemberOnboardingUserState(),
    shouldAutoOpen: false,
    canEditConfig: true,
    ...extra,
  };
}

describe("MemberOnboardingSettings", () => {
  beforeEach(() => {
    jest.clearAllMocks();
  });

  afterEach(() => {
    cleanup();
  });

  test("flips Automatic Member Onboarding toggle and saves immediately", async () => {
    const initial: MemberOnboardingAnswer = createAnswer();
    getAnswerMock.mockResolvedValue(initial);
    updateConfigMock.mockResolvedValue({
      ...initial.config,
      openForNewMembersOnJoin: true,
      enabledAt: "2026-12-01T12:00:00.000Z",
    });

    render(
      <MemoryRouter>
        <MemberOnboardingSettings />
      </MemoryRouter>,
    );

    const toggle: HTMLElement = await screen.findByTestId(
      "member-onboarding-auto-toggle",
    );
    expect(toggle).toHaveAttribute("aria-checked", "false");

    fireEvent.click(toggle);

    await waitFor(() => {
      expect(updateConfigMock).toHaveBeenCalledWith({
        openForNewMembersOnJoin: true,
      });
      expect(
        screen.getByTestId("member-onboarding-auto-saved"),
      ).toHaveTextContent("Saved");
    });
  });

  test("validates unsafe HTML/links, renders live preview, and saves team welcome instructions", async () => {
    const initial: MemberOnboardingAnswer = createAnswer();
    getAnswerMock.mockResolvedValue(initial);
    updateConfigMock.mockResolvedValue({
      ...initial.config,
      customInstructionsTitle: "SRE Welcome",
      customInstructionsMarkdown: "Read [Runbook](https://wiki.example.com)",
      customInstructionsStepMode: MemberOnboardingStepMode.Optional,
    });

    render(
      <MemoryRouter>
        <MemberOnboardingSettings />
      </MemoryRouter>,
    );

    const titleInput: HTMLElement = await screen.findByTestId(
      "member-onboarding-instructions-title",
    );
    const markdownArea: HTMLElement = screen.getByTestId(
      "member-onboarding-instructions-markdown",
    );
    const saveButton: HTMLElement = screen.getByTestId(
      "member-onboarding-save-instructions",
    );

    // Unsafe raw HTML disables Save and hides preview
    fireEvent.change(markdownArea, {
      target: { value: "<script>alert(1)</script>" },
    });
    expect(saveButton).toBeDisabled();
    expect(
      screen.queryByTestId("member-onboarding-instructions-preview"),
    ).not.toBeInTheDocument();

    // Safe Markdown renders live preview and enables Save
    fireEvent.change(titleInput, { target: { value: "SRE Welcome" } });
    fireEvent.change(markdownArea, {
      target: { value: "Read [Runbook](https://wiki.example.com)" },
    });

    expect(
      screen.getByTestId("member-onboarding-instructions-preview"),
    ).toHaveTextContent("Read [Runbook](https://wiki.example.com)");
    expect(saveButton).not.toBeDisabled();

    fireEvent.click(saveButton);

    await waitFor(() => {
      expect(updateConfigMock).toHaveBeenCalledWith({
        customInstructionsTitle: "SRE Welcome",
        customInstructionsMarkdown: "Read [Runbook](https://wiki.example.com)",
        customInstructionsStepMode: MemberOnboardingStepMode.Optional,
      });
      expect(toastSuccessMock).toHaveBeenCalledTimes(1);
    });
  });

  test("shows read-only notice for non-admins and navigates to preview", async () => {
    getAnswerMock.mockResolvedValue(createAnswer({}, { canEditConfig: false }));

    render(
      <MemoryRouter>
        <MemberOnboardingSettings />
      </MemoryRouter>,
    );

    expect(
      await screen.findByTestId("member-onboarding-settings-readonly"),
    ).toBeInTheDocument();
    expect(screen.getByTestId("member-onboarding-auto-toggle")).toHaveAttribute(
      "aria-disabled",
      "true",
    );
    expect(
      screen.queryByTestId("member-onboarding-save-instructions"),
    ).not.toBeInTheDocument();

    fireEvent.click(screen.getByTestId("member-onboarding-preview-button"));
    expect(navigateMock).toHaveBeenCalledTimes(1);
    expect(String(navigateMock.mock.calls[0]![0])).toContain(
      "/user-settings/onboarding",
    );
  });
});
