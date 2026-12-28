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
  act,
  cleanup,
  fireEvent,
  render,
  screen,
} from "@testing-library/react";
import * as React from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";
import Project from "../../../Models/DatabaseModels/Project";
import { CREATE_FORM_QUERY_STRING } from "../../../Types/CreateFormAddress";
import ObjectID from "../../../Types/ObjectID";
import ProductKey from "../../../Types/Product/ProductKey";
import { ServerProductOffReason } from "../../../Types/Product/ServerProducts";
import { getEmptyProjectProductsAnswer } from "../../../Types/Product/ProjectProductsAnswer";
import { PaletteCreateActionGates } from "../../../../App/FeatureSet/Dashboard/src/Components/CommandPalette/DashboardCommandPaletteHelpers";
import QuickCreate, {
  getHeaderQuickCreateActions,
  HeaderQuickCreateAction,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Header/QuickCreate";
import DashboardKeyboardShortcuts from "../../../../App/FeatureSet/Dashboard/src/Components/KeyboardShortcuts/DashboardKeyboardShortcuts";
import PageMap from "../../../../App/FeatureSet/Dashboard/src/Utils/PageMap";
import ProjectProducts from "../../../../App/FeatureSet/Dashboard/src/Utils/ProjectProducts/ProjectProductsStore";
import {
  DashboardGoToShortcut,
  findDashboardGoToShortcut,
  getChordHudGoToShortcuts,
} from "../../../../App/FeatureSet/Dashboard/src/Utils/KeyboardShortcuts";
import {
  hasOpenModalDialog,
  KEYBOARD_SEQUENCE_TIMEOUT_IN_MS,
} from "../../../UI/Utils/GlobalKeyboardShortcut";

const navigateMock: MockFunction = getJestMockFunction();
const getCurrentProjectIdMock: MockFunction = getJestMockFunction();

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (key: string, defaultValue?: string): string => {
          return defaultValue ?? key;
        },
      };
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
      isOnThisPage: () => {
        return false;
      },
      isStartWith: () => {
        return false;
      },
    },
  };
});

jest.mock("../../../UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: () => {
        return getCurrentProjectIdMock();
      },
    },
  };
});

const PROJECT_ID: string = "b7000000-0000-4000-8000-000000000099";

function makeProject(): Project {
  const project: Project = new Project();
  project._id = PROJECT_ID;
  project.name = "Acme Prod";
  return project;
}

const ALL_GATES: PaletteCreateActionGates = {
  canCreateIncident: true,
  canCreateMonitor: true,
  canCreateAlert: true,
  canCreateScheduledMaintenance: true,
  canCreateAnnouncement: true,
  canCreateStatusPage: true,
  canInviteUser: true,
};

const NO_GATES: PaletteCreateActionGates = {
  canCreateIncident: false,
  canCreateMonitor: false,
  canCreateAlert: false,
  canCreateScheduledMaintenance: false,
  canCreateAnnouncement: false,
  canCreateStatusPage: false,
  canInviteUser: false,
};

beforeEach(() => {
  jest.useFakeTimers();
  navigateMock.mockReset();
  getCurrentProjectIdMock.mockReturnValue(new ObjectID(PROJECT_ID));
  ProjectProducts.reset();
});

afterEach(() => {
  cleanup();
  jest.clearAllTimers();
  jest.useRealTimers();
  ProjectProducts.reset();
});

describe("Header + Quick Create menu (#11990)", () => {
  test("filters actions by user permissions, hidden products and server-off products", () => {
    expect(
      getHeaderQuickCreateActions(ALL_GATES).map(
        (a: HeaderQuickCreateAction) => {
          return a.id;
        },
      ),
    ).toEqual([
      "declare-incident",
      "create-monitor",
      "create-status-page",
      "schedule-maintenance",
      "invite-team-member",
    ]);

    expect(getHeaderQuickCreateActions(NO_GATES)).toEqual([]);

    expect(
      getHeaderQuickCreateActions(
        {
          ...NO_GATES,
          canCreateIncident: true,
          canCreateMonitor: true,
          canInviteUser: true,
        },
        { [ProductKey.Monitors]: ServerProductOffReason.SwitchedOff },
        [ProductKey.Incidents],
      ).map((a: HeaderQuickCreateAction) => {
        return a.id;
      }),
    ).toEqual(["invite-team-member"]);
  });

  test("renders nothing when no project is selected or user has no permitted actions", () => {
    const { container: noProjectContainer } = render(
      <QuickCreate selectedProject={null} gates={ALL_GATES} />,
    );
    expect(noProjectContainer.innerHTML).toBe("");

    const { container: noGatesContainer } = render(
      <QuickCreate selectedProject={makeProject()} gates={NO_GATES} />,
    );
    expect(noGatesContainer.innerHTML).toBe("");
  });

  test("opens Quick Create menu with permitted actions and appends create-form query for list create flows", () => {
    render(
      <QuickCreate
        selectedProject={makeProject()}
        gates={{
          ...NO_GATES,
          canCreateIncident: true,
          canCreateStatusPage: true,
          canInviteUser: true,
        }}
      />,
    );

    const trigger: HTMLElement = screen.getByRole("button", {
      name: "Quick Create",
    });
    fireEvent.click(trigger);

    expect(
      screen.getByRole("menuitem", { name: "Declare Incident" }),
    ).toHaveAttribute("href", `/dashboard/${PROJECT_ID}/incidents/create`);
    expect(
      screen.getByRole("menuitem", { name: "Create Status Page" }),
    ).toHaveAttribute(
      "href",
      `/dashboard/${PROJECT_ID}/status-pages${CREATE_FORM_QUERY_STRING}`,
    );
    expect(
      screen.getByRole("menuitem", { name: "Invite Team Member" }),
    ).toHaveAttribute(
      "href",
      `/dashboard/${PROJECT_ID}/users${CREATE_FORM_QUERY_STRING}`,
    );
    expect(
      screen.queryByRole("menuitem", { name: "Create Monitor" }),
    ).toBeNull();
  });
});

describe("Global G chord HUD and G→P shortcut (#11990)", () => {
  test("G then P maps to Project Settings and appears in the chord HUD catalog", () => {
    expect(findDashboardGoToShortcut("p")?.pageMap).toBe(PageMap.SETTINGS);
    expect(
      getChordHudGoToShortcuts([]).map((s: DashboardGoToShortcut) => {
        return s.key;
      }),
    ).toEqual(["h", "m", "i", "a", "s", "p"]);
  });

  test("pressing G shows non-blocking chord HUD, Escape cancels it, timeout hides it, and G then P navigates to Settings", () => {
    render(<DashboardKeyboardShortcuts />);

    expect(screen.queryByTestId("keyboard-chord-hud")).toBeNull();

    // Press G -> HUD appears and is NOT a modal dialog
    act(() => {
      fireEvent.keyDown(document, { key: "g" });
    });

    const hud: HTMLElement = screen.getByTestId("keyboard-chord-hud");
    expect(hud).toBeInTheDocument();
    expect(hud).toHaveClass("ou-animate-menu-in");
    expect(hasOpenModalDialog(document)).toBe(false);
    expect(hud).toHaveTextContent("Home");
    expect(hud).toHaveTextContent("Monitors");
    expect(hud).toHaveTextContent("Incidents");
    expect(hud).toHaveTextContent("Alerts");
    expect(hud).toHaveTextContent("Status Pages");
    expect(hud).toHaveTextContent("Settings");

    // Escape cancels the armed chord and hides the HUD
    act(() => {
      fireEvent.keyDown(document, { key: "Escape" });
    });
    expect(screen.queryByTestId("keyboard-chord-hud")).toBeNull();

    // Re-arm and let the sequence timeout auto-hide the HUD
    act(() => {
      fireEvent.keyDown(document, { key: "g" });
    });
    expect(screen.getByTestId("keyboard-chord-hud")).toBeInTheDocument();

    act(() => {
      jest.advanceTimersByTime(KEYBOARD_SEQUENCE_TIMEOUT_IN_MS + 50);
    });
    expect(screen.queryByTestId("keyboard-chord-hud")).toBeNull();

    // G then P navigates to Project Settings and hides the HUD
    act(() => {
      fireEvent.keyDown(document, { key: "g" });
    });
    act(() => {
      fireEvent.keyDown(document, { key: "p" });
    });

    expect(screen.queryByTestId("keyboard-chord-hud")).toBeNull();
    expect(navigateMock).toHaveBeenCalledTimes(1);
    expect(String(navigateMock.mock.calls[0]?.[0])).toBe(
      `/dashboard/${PROJECT_ID}/settings/`,
    );
  });

  test("chord HUD omits products hidden for the project", () => {
    ProjectProducts.setAnswer(PROJECT_ID, {
      ...getEmptyProjectProductsAnswer(),
      hidden: [ProductKey.StatusPages],
    });

    render(<DashboardKeyboardShortcuts />);

    act(() => {
      fireEvent.keyDown(document, { key: "g" });
    });

    const hud: HTMLElement = screen.getByTestId("keyboard-chord-hud");
    expect(hud).toHaveTextContent("Monitors");
    expect(hud).not.toHaveTextContent("Status Pages");
  });
});
