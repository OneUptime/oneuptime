import {
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import "@testing-library/jest-dom";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
} from "@testing-library/react";
import * as React from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";
import Route from "../../../Types/API/Route";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import DashboardCommandPalette from "../../../../App/FeatureSet/Dashboard/src/Components/CommandPalette/DashboardCommandPalette";
import { slugifyPaletteCommandId } from "../../../../App/FeatureSet/Dashboard/src/Components/CommandPalette/DashboardCommandPaletteHelpers";
import DashboardNavbar from "../../../../App/FeatureSet/Dashboard/src/Components/NavBar/NavBar";
import EventName from "../../../../App/FeatureSet/Dashboard/src/Utils/EventName";
import PageMap from "../../../../App/FeatureSet/Dashboard/src/Utils/PageMap";
import RouteMap from "../../../../App/FeatureSet/Dashboard/src/Utils/RouteMap";
import ProjectProducts from "../../../../App/FeatureSet/Dashboard/src/Utils/ProjectProducts/ProjectProductsStore";
import ProductKey from "../../../Types/Product/ProductKey";
import { getEmptyProjectProductsAnswer } from "../../../Types/Product/ProjectProductsAnswer";
import GlobalEvents from "../../../UI/Utils/GlobalEvents";
import LeaveGuard, { LeavePageFunction } from "../../../UI/Utils/LeaveGuard";
import Project from "../../../Models/DatabaseModels/Project";
import RememberedChoice from "../../../UI/Utils/RememberedChoice";
import ThemeUtil from "../../../UI/Utils/Theme";
import {
  THEME_STORAGE_KEY,
  ThemePreference,
} from "../../../Types/Theme/ThemePreference";
import {
  HelpChoice,
  HelpItem,
  ONEUPTIME_REPORT_ISSUE_URL,
} from "../../../Types/HelpAndSupport/HelpAndSupport";
import ProductFeedback from "../../../UI/Utils/ProductFeedback";
import {
  forgetHelpAndSupport,
  helpAndSupportWith,
  setSignedInHelpAndSupport,
} from "../../Helpers/HelpAndSupportEnvironment";

/*
 * The flagship interaction of the command palette — press Cmd/Ctrl+K anywhere
 * on the dashboard and the palette appears — lives entirely in the
 * DashboardCommandPalette host: a document-level keydown listener plus a
 * GlobalEvents subscription. The App suite runs in plain node and can only
 * pin source patterns, so this suite actually mounts the host (real
 * CommandPalette underneath, portal and all) and fires the real events.
 *
 * Escape/close-key semantics inside the open palette are deliberately NOT
 * pinned here — they belong to the Common CommandPalette's own contract. This
 * suite owns the host's chord, its politeness rules, the global toggle event,
 * listener cleanup, and searching the real dashboard navigation catalog.
 */

const navigateMock: MockFunction = getJestMockFunction();
const getListMock: MockFunction = getJestMockFunction();
const getCurrentProjectIdMock: MockFunction = getJestMockFunction();
const getCurrentProjectMock: MockFunction = getJestMockFunction();
const getAllPermissionsMock: MockFunction = getJestMockFunction();
const isMasterAdminMock: MockFunction = getJestMockFunction();
let navigationTranslations: Record<string, string> = {};
let isBillingEnabled: boolean = false;
let pageSearchAreasBuilds: number = 0;

/*
 * The arrow wrappers are load bearing: jest.mock is hoisted above the
 * compiled requires, so the consts above are still in their temporal dead
 * zone when the factory body runs. Dereferencing them lazily, at call time,
 * is what works (same pattern as InvestigationPanel.test.tsx).
 */
jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (key: string, defaultValue?: string): string => {
          return navigationTranslations[key] ?? defaultValue ?? key;
        },
      };
    },
  };
});

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (...args: Array<unknown>) => {
        return getListMock(...args);
      },
    },
  };
});

jest.mock("../../../UI/Utils/Navigation", () => {
  return {
    __esModule: true,
    default: {
      isOnThisPage: () => {
        return false;
      },
      isStartWith: () => {
        return false;
      },
      navigate: (...args: Array<unknown>) => {
        return navigateMock(...args);
      },
    },
  };
});

jest.mock("../../../UI/Utils/Permission", () => {
  return {
    __esModule: true,
    default: {
      getAllPermissions: (...args: Array<unknown>) => {
        return getAllPermissionsMock(...args);
      },
      // The rows PermissionGate reads the blocks from: none.
      getProjectPermissions: (): null => {
        return null;
      },
    },
  };
});

jest.mock("../../../UI/Utils/User", () => {
  return {
    __esModule: true,
    default: {
      isMasterAdmin: (...args: Array<unknown>) => {
        return isMasterAdminMock(...args);
      },
    },
  };
});

jest.mock("../../../UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: (...args: Array<unknown>) => {
        return getCurrentProjectIdMock(...args);
      },
      getCurrentProject: (...args: Array<unknown>) => {
        return getCurrentProjectMock(...args);
      },
    },
  };
});

/*
 * Billing pages exist only where billing is on. A getter in a factory
 * object is copied once, so it is defined on the copy instead.
 */
jest.mock("../../../UI/Config", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "../../../UI/Config",
  ) as Record<string, unknown>;
  const config: Record<string, unknown> = { ...actual };

  Object.defineProperty(config, "BILLING_ENABLED", {
    enumerable: true,
    get: (): boolean => {
      return isBillingEnabled;
    },
  });

  return config;
});

/*
 * Counts how often the page rows are built: a re-render of an open Search
 * reuses them, and a change in what the user may do rebuilds them.
 */
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/CommandPalette/PageSearchIndex",
  () => {
    const actual: Record<string, unknown> = jest.requireActual(
      "../../../../App/FeatureSet/Dashboard/src/Components/CommandPalette/PageSearchIndex",
    ) as Record<string, unknown>;
    const getPageSearchAreas: () => unknown = actual[
      "getPageSearchAreas"
    ] as () => unknown;

    return {
      ...actual,
      getPageSearchAreas: (): unknown => {
        pageSearchAreasBuilds++;
        return getPageSearchAreas();
      },
    };
  },
);

function palette(): HTMLElement | null {
  return screen.queryByTestId("command-palette");
}

function productsMenu(): HTMLElement | null {
  return screen.queryByRole("dialog", { name: "Products menu" });
}

function renderDashboardChrome(): void {
  render(
    <>
      <DashboardNavbar show={true} />
      <DashboardCommandPalette />
    </>,
  );
}

/*
 * The chord is dispatched on document.body — where real key events land when
 * no input is focused — and bubbles up to the host's document-level listener.
 */
function pressChord(init: KeyboardEventInit): void {
  fireEvent.keyDown(document.body, init);
}

beforeAll(() => {
  // The products menu keeps its keyboard selection in view when it opens.
  Element.prototype.scrollIntoView = (): void => {};
});

beforeEach(() => {
  /*
   * The open panel schedules an enter-transition frame (rAF + fallback
   * timer); fake timers keep those under act()'s control.
   */
  jest.useFakeTimers();
  window.localStorage.clear();
  navigationTranslations = {
    "navbar.items.rumTitle": "Real User Monitoring",
    "navbar.items.kubernetesTitle": "Kubernetes",
    "navbar.items.servicesTitle": "Services",
  };
  getCurrentProjectIdMock.mockReturnValue(null);
  getCurrentProjectMock.mockReturnValue(null);
  getAllPermissionsMock.mockReturnValue([]);
  isMasterAdminMock.mockReturnValue(false);
  getListMock.mockResolvedValue({ data: [], count: 0 } as never);
  isBillingEnabled = false;
  pageSearchAreasBuilds = 0;
});

afterEach(() => {
  cleanup();
  jest.clearAllTimers();
  jest.useRealTimers();
  navigateMock.mockReset();
  getListMock.mockReset();
  getCurrentProjectIdMock.mockReset();
  getCurrentProjectMock.mockReset();
  getAllPermissionsMock.mockReset();
  isMasterAdminMock.mockReset();
});

describe("DashboardCommandPalette Cmd/Ctrl+K chord", () => {
  test("Cmd+K on the document opens the palette", () => {
    render(<DashboardCommandPalette />);
    expect(palette()).toBeNull();

    pressChord({ key: "k", metaKey: true });

    expect(palette()).toBeInTheDocument();
  });

  test("the same chord closes an open palette", () => {
    render(<DashboardCommandPalette />);

    pressChord({ key: "k", metaKey: true });
    expect(palette()).toBeInTheDocument();

    pressChord({ key: "k", metaKey: true });
    expect(palette()).toBeNull();
  });

  test("Ctrl+K works exactly like Cmd+K (Windows/Linux)", () => {
    render(<DashboardCommandPalette />);

    pressChord({ key: "k", ctrlKey: true });
    expect(palette()).toBeInTheDocument();

    pressChord({ key: "k", ctrlKey: true });
    expect(palette()).toBeNull();
  });

  test("a chord another handler already claimed (defaultPrevented) is ignored", () => {
    render(<DashboardCommandPalette />);

    /*
     * A capture-phase window listener models "some earlier handler took this
     * chord": it runs before the host's document listener and claims the
     * event, exactly the situation defaultPrevented is checked for.
     */
    const claimChord: (event: KeyboardEvent) => void = (
      event: KeyboardEvent,
    ): void => {
      event.preventDefault();
    };
    window.addEventListener("keydown", claimChord, { capture: true });

    try {
      pressChord({ key: "k", metaKey: true });
      expect(palette()).toBeNull();
    } finally {
      window.removeEventListener("keydown", claimChord, { capture: true });
    }

    // And with the claimer gone the same chord opens the palette again.
    pressChord({ key: "k", metaKey: true });
    expect(palette()).toBeInTheDocument();
  });

  test("extra modifiers on the chord do not open the palette", () => {
    render(<DashboardCommandPalette />);

    pressChord({ key: "k", metaKey: true, shiftKey: true });
    pressChord({ key: "k", ctrlKey: true, altKey: true });
    pressChord({ key: "k" });

    expect(palette()).toBeNull();
  });
});

describe("DashboardCommandPalette navigation keyword search", () => {
  test.each([
    ["RUM", "Real User Monitoring", "rum"],
    ["  rUm  ", "Real User Monitoring", "rum"],
    ["web vitals", "Real User Monitoring", "rum"],
    ["session replay", "Real User Monitoring", "rum"],
    ["k8s", "Kubernetes", "kubernetes"],
    ["  K8S  ", "Kubernetes", "kubernetes"],
    ["pods", "Kubernetes", "kubernetes"],
    ["apm", "Services", "service"],
    ["error budgets", "SLOs", "slos"],
  ])(
    "%s finds %s and navigates to the selected project's page",
    (query: string, title: string, path: string) => {
      getCurrentProjectIdMock.mockReturnValue(new ObjectID("project-a"));
      render(<DashboardCommandPalette />);
      pressChord({ key: "k", metaKey: true });

      fireEvent.change(screen.getByTestId("command-palette-input"), {
        target: { value: query },
      });

      const option: HTMLElement = screen.getByTestId(
        `command-palette-option-nav-dashboard-projectid-${path}`,
      );
      expect(option).toHaveTextContent(title);
      fireEvent.click(option);

      expect(navigateMock).toHaveBeenCalledTimes(1);
      expect(navigateMock).toHaveBeenCalledWith(
        new Route(`/dashboard/project-a/${path}`),
      );
      expect(palette()).not.toBeInTheDocument();
    },
  );

  test.each(["siem", "soar", "security cases"])(
    "%s finds Security Events, which opens on its overview",
    (query: string) => {
      getCurrentProjectIdMock.mockReturnValue(new ObjectID("project-a"));
      render(<DashboardCommandPalette />);
      pressChord({ key: "k", metaKey: true });

      fireEvent.change(screen.getByTestId("command-palette-input"), {
        target: { value: query },
      });

      // The option is named for the product; it opens the product's overview.
      const option: HTMLElement = screen.getByTestId(
        "command-palette-option-nav-dashboard-projectid-security-events",
      );
      expect(option).toHaveTextContent("Security Events");
      fireEvent.click(option);

      expect(navigateMock).toHaveBeenCalledTimes(1);
      expect(navigateMock).toHaveBeenCalledWith(
        new Route("/dashboard/project-a/security-events/overview"),
      );
      expect(palette()).not.toBeInTheDocument();
    },
  );

  /*
   * Empty-query browse mode stays concise (#11668): only Essentials and
   * pinned products are shown while browsing (with a browse hint), while
   * Security Events and Data Security remain searchable under Security.
   */
  test("empty-query browse shows Essentials + hint instead of dumping all 47 products, and searching still finds Security products under Security (#11668)", () => {
    navigationTranslations = {
      "navbar.categories.essentials": "Essentials",
      "navbar.categories.observability": "Observability",
      "navbar.categories.security": "Security",
    };
    getCurrentProjectIdMock.mockReturnValue(new ObjectID("project-a"));
    render(<DashboardCommandPalette />);
    pressChord({ key: "k", metaKey: true });

    // Essentials are listed while browsing, along with the browse hint.
    expect(
      screen.getByTestId("command-palette-section-essentials"),
    ).toBeInTheDocument();
    expect(screen.getByTestId("command-palette-browse-hint")).toHaveTextContent(
      "Type to search all 47 products, settings, and records",
    );

    // Non-essential unpinned products are not dumped in empty-query browse mode.
    expect(screen.queryByTestId("command-palette-section-security")).toBeNull();
    expect(
      screen.queryByTestId("command-palette-section-observability"),
    ).toBeNull();

    // Typing "security" finds Security Events and Data Security under Security.
    fireEvent.change(screen.getByTestId("command-palette-input"), {
      target: { value: "security" },
    });
    expect(screen.queryByTestId("command-palette-browse-hint")).toBeNull();

    const security: HTMLElement = screen.getByTestId(
      "command-palette-section-security",
    );
    expect(security).toHaveAttribute("aria-label", "Security");
    expect(
      Array.from(
        security.querySelectorAll('[data-testid^="command-palette-option-"]'),
      ).map((option: Element): string => {
        return option.getAttribute("data-testid") || "";
      }),
    ).toEqual([
      "command-palette-option-nav-dashboard-projectid-security-events",
      "command-palette-option-nav-dashboard-projectid-data-security",
    ]);
  });

  test.each(["dspm", "gdpr", "data classification"])(
    "%s finds Data Security under Security, which opens on its overview",
    (query: string) => {
      navigationTranslations = {
        "navbar.categories.security": "Security",
      };
      getCurrentProjectIdMock.mockReturnValue(new ObjectID("project-a"));
      render(<DashboardCommandPalette />);
      pressChord({ key: "k", metaKey: true });

      fireEvent.change(screen.getByTestId("command-palette-input"), {
        target: { value: query },
      });

      const option: HTMLElement = screen.getByTestId(
        "command-palette-option-nav-dashboard-projectid-data-security",
      );
      expect(option).toHaveTextContent("Data Security");
      expect(
        screen.getByTestId("command-palette-section-security"),
      ).toContainElement(option);
      fireEvent.click(option);

      expect(navigateMock).toHaveBeenCalledTimes(1);
      expect(navigateMock).toHaveBeenCalledWith(
        new Route("/dashboard/project-a/data-security/overview"),
      );
      expect(palette()).not.toBeInTheDocument();
    },
  );

  test("Enter opens the Kubernetes keyword result", () => {
    getCurrentProjectIdMock.mockReturnValue(new ObjectID("project-a"));
    render(<DashboardCommandPalette />);
    pressChord({ key: "k", ctrlKey: true });
    const input: HTMLElement = screen.getByTestId("command-palette-input");

    fireEvent.change(input, { target: { value: "k8s" } });
    expect(screen.getAllByRole("option")[0]).toHaveTextContent("Kubernetes");
    fireEvent.keyDown(input, { key: "Enter" });

    expect(navigateMock).toHaveBeenCalledWith(
      new Route("/dashboard/project-a/kubernetes"),
    );
    expect(palette()).not.toBeInTheDocument();
  });

  test.each([
    ["RUM", "rum"],
    ["k8s", "kubernetes"],
  ])(
    "%s keeps using the current project's route after a project switch",
    (query: string, path: string) => {
      getCurrentProjectIdMock.mockReturnValue(new ObjectID("project-a"));
      const view: ReturnType<typeof render> = render(
        <DashboardCommandPalette />,
      );
      pressChord({ key: "k", metaKey: true });
      fireEvent.change(screen.getByTestId("command-palette-input"), {
        target: { value: query },
      });
      expect(
        screen.getByTestId(
          `command-palette-option-nav-dashboard-projectid-${path}`,
        ),
      ).toBeInTheDocument();

      getCurrentProjectIdMock.mockReturnValue(new ObjectID("project-b"));
      view.rerender(<DashboardCommandPalette />);
      fireEvent.click(
        screen.getByTestId(
          `command-palette-option-nav-dashboard-projectid-${path}`,
        ),
      );

      expect(navigateMock).toHaveBeenCalledWith(
        new Route(`/dashboard/project-b/${path}`),
      );
    },
  );

  test.each([
    ["RUM", "rum", "navbar.items.rumTitle", "Surveillance des utilisateurs"],
    ["k8s", "kubernetes", "navbar.items.kubernetesTitle", "Orchestration"],
  ])(
    "%s still finds the page after its title is translated",
    (query: string, path: string, translationKey: string, title: string) => {
      getCurrentProjectIdMock.mockReturnValue(new ObjectID("project-a"));
      const view: ReturnType<typeof render> = render(
        <DashboardCommandPalette />,
      );
      pressChord({ key: "k", metaKey: true });
      fireEvent.change(screen.getByTestId("command-palette-input"), {
        target: { value: query },
      });

      navigationTranslations[translationKey] = title;
      view.rerender(<DashboardCommandPalette />);

      const option: HTMLElement = screen.getByTestId(
        `command-palette-option-nav-dashboard-projectid-${path}`,
      );
      expect(option).toHaveTextContent(title);
      fireEvent.click(option);
      expect(navigateMock).toHaveBeenCalledWith(
        new Route(`/dashboard/project-a/${path}`),
      );
    },
  );

  test.each(["RUM", "k8s"])(
    "%s does not expose project routes when no project is selected",
    (query: string) => {
      render(<DashboardCommandPalette />);
      pressChord({ key: "k", metaKey: true });
      fireEvent.change(screen.getByTestId("command-palette-input"), {
        target: { value: query },
      });

      expect(
        screen.queryByTestId(
          "command-palette-option-nav-dashboard-projectid-rum",
        ),
      ).not.toBeInTheDocument();
      expect(
        screen.queryByTestId(
          "command-palette-option-nav-dashboard-projectid-kubernetes",
        ),
      ).not.toBeInTheDocument();
      expect(navigateMock).not.toHaveBeenCalled();
    },
  );
});

/*
 * "If I search for API keys or if I search for Delete Project, we do not
 * have that in search. Can you please index more pages that are part of
 * project settings or other pages, for example, on call schedules, on-call
 * policy, and all that stuff?" (the maintainer)
 */
describe("DashboardCommandPalette finds every page the menus link to", () => {
  // The row of a page, by its PageMap key: ids come from the route template.
  const pageOptionTestId: (pageKey: PageMap, queryString?: string) => string = (
    pageKey: PageMap,
    queryString?: string,
  ): string => {
    return `command-palette-option-${slugifyPaletteCommandId(
      "page",
      RouteMap[pageKey]!.toString() + (queryString || ""),
    )}`;
  };

  const search: (query: string) => void = (query: string): void => {
    pressChord({ key: "k", metaKey: true });
    fireEvent.change(screen.getByTestId("command-palette-input"), {
      target: { value: query },
    });
  };

  const optionTestIds: () => Array<string> = (): Array<string> => {
    return screen.getAllByRole("option").map((option: HTMLElement): string => {
      return option.getAttribute("data-testid") || "";
    });
  };

  const breadcrumbOf: (optionTestId: string) => string = (
    optionTestId: string,
  ): string => {
    // What the eye reads: the crumbs joined by the drawn arrows.
    const breadcrumb: HTMLElement = screen.getByTestId(
      `${optionTestId}-breadcrumb`,
    );
    return Array.from(breadcrumb.childNodes)
      .filter((node: ChildNode): boolean => {
        return !(
          node instanceof HTMLElement && node.classList.contains("sr-only")
        );
      })
      .map((node: ChildNode): string => {
        return node.textContent || "";
      })
      .join("")
      .replace(/›/g, " › ")
      .replace(/\s+/g, " ")
      .trim();
  };

  beforeEach(() => {
    getCurrentProjectIdMock.mockReturnValue(new ObjectID("project-a"));
    // The products menu's names, as en.json holds them.
    navigationTranslations = {
      ...navigationTranslations,
      "navbar.items.projectSettingsTitle": "Project Settings",
      "navbar.items.incidentsTitle": "Incidents",
      "navbar.items.alertsTitle": "Alerts",
      "navbar.items.onCallDutyTitle": "On-Call Duty",
    };
  });

  test("'api keys' opens API Keys, shown under Project Settings > Advanced", () => {
    render(<DashboardCommandPalette />);
    search("api keys");

    const apiKeys: string = pageOptionTestId(PageMap.SETTINGS_APIKEYS);

    // The best match is first, so Enter opens it.
    expect(optionTestIds()[0]).toBe(apiKeys);
    expect(screen.getByTestId(apiKeys)).toHaveTextContent("API Keys");
    expect(breadcrumbOf(apiKeys)).toBe("Project Settings › Advanced");
    expect(
      screen.getByTestId("command-palette-section-pages"),
    ).toContainElement(screen.getByTestId(apiKeys));

    fireEvent.keyDown(screen.getByTestId("command-palette-input"), {
      key: "Enter",
    });

    expect(navigateMock).toHaveBeenCalledWith(
      new Route("/dashboard/project-a/settings/api-keys"),
    );
    expect(palette()).not.toBeInTheDocument();
  });

  test("'delete project' offers Delete Project to someone who may delete it, and opens the Danger Zone", () => {
    getAllPermissionsMock.mockReturnValue([Permission.ProjectOwner]);
    render(<DashboardCommandPalette />);
    search("delete project");

    const action: string = "command-palette-option-page-action-delete-project";

    expect(optionTestIds()[0]).toBe(action);
    expect(screen.getByTestId(action)).toHaveTextContent("Delete Project");
    expect(breadcrumbOf(action)).toBe("Project Settings › Danger Zone");
    expect(
      screen.getByTestId("command-palette-section-actions"),
    ).toContainElement(screen.getByTestId(action));
    /*
     * The page is named Delete Project too (#9134), so the action stands in
     * for it: one row, not two that open one place.
     */
    expect(optionTestIds()).not.toContain(
      pageOptionTestId(PageMap.SETTINGS_DANGERZONE),
    );

    fireEvent.click(screen.getByTestId(action));

    expect(navigateMock).toHaveBeenCalledWith(
      new Route("/dashboard/project-a/settings/danger-zone"),
    );
  });

  test("Delete Project is not offered without the permission; the Danger Zone page still is", () => {
    getAllPermissionsMock.mockReturnValue([Permission.ProjectMember]);
    render(<DashboardCommandPalette />);
    search("delete project");

    expect(optionTestIds()).not.toContain(
      "command-palette-option-page-action-delete-project",
    );
    expect(optionTestIds()[0]).toBe(
      pageOptionTestId(PageMap.SETTINGS_DANGERZONE),
    );
  });

  test("a master admin may always delete the project", () => {
    isMasterAdminMock.mockReturnValue(true);
    render(<DashboardCommandPalette />);
    search("delete project");

    expect(optionTestIds()[0]).toBe(
      "command-palette-option-page-action-delete-project",
    );
  });

  test.each([
    ["on-call schedules", PageMap.ON_CALL_DUTY_SCHEDULES],
    ["on call schedule", PageMap.ON_CALL_DUTY_SCHEDULES],
    ["rota", PageMap.ON_CALL_DUTY_SCHEDULES],
    ["on-call policy", PageMap.ON_CALL_DUTY_POLICIES],
    ["escalation policies", PageMap.ON_CALL_DUTY_POLICIES],
    ["sso", PageMap.SETTINGS_SSO],
    ["saml", PageMap.SETTINGS_SSO],
    ["labels", PageMap.SETTINGS_LABELS],
    ["ingestion keys", PageMap.SETTINGS_TELEMETRY_INGESTION_KEYS],
    ["2fa", PageMap.USER_TWO_FACTOR_AUTH],
    ["change password", PageMap.USER_PROFILE_PASSWORD],
    ["incident severity", PageMap.INCIDENTS_SETTINGS_SEVERITY],
    ["incident custom fields", PageMap.INCIDENTS_SETTINGS_CUSTOM_FIELDS],
    ["notification methods", PageMap.USER_SETTINGS_NOTIFICATION_METHODS],
    ["scrub rules", PageMap.LOGS_SETTINGS_SCRUB_RULES],
  ])("'%s' opens %s first", (query: string, pageKey: PageMap) => {
    render(<DashboardCommandPalette />);
    search(query);

    expect(optionTestIds()[0]).toBe(pageOptionTestId(pageKey));
  });

  test("pages with one title are told apart by where they live", () => {
    render(<DashboardCommandPalette />);
    search("custom fields");

    const incidents: string = pageOptionTestId(
      PageMap.INCIDENTS_SETTINGS_CUSTOM_FIELDS,
    );
    const alerts: string = pageOptionTestId(
      PageMap.ALERTS_SETTINGS_CUSTOM_FIELDS,
    );

    expect(breadcrumbOf(incidents)).toBe("Incidents › Settings");
    expect(breadcrumbOf(alerts)).toBe("Alerts › Settings");
  });

  test("pages are offered while searching only: browsing lists the products and actions", () => {
    render(<DashboardCommandPalette />);
    pressChord({ key: "k", metaKey: true });

    expect(
      screen.queryByTestId("command-palette-section-pages"),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByTestId(pageOptionTestId(PageMap.SETTINGS_APIKEYS)),
    ).not.toBeInTheDocument();
    expect(
      screen.getByTestId("command-palette-section-actions"),
    ).toBeInTheDocument();
  });

  test("a page opened from search is offered again under Recent", () => {
    render(<DashboardCommandPalette />);
    search("api keys");
    fireEvent.click(
      screen.getByTestId(pageOptionTestId(PageMap.SETTINGS_APIKEYS)),
    );

    pressChord({ key: "k", metaKey: true });

    const recentApiKeys: string = pageOptionTestId(
      PageMap.SETTINGS_APIKEYS,
    ).replace("command-palette-option-", "command-palette-option-recent-");

    expect(
      screen.getByTestId("command-palette-section-recent"),
    ).toContainElement(screen.getByTestId(recentApiKeys));
    expect(breadcrumbOf(recentApiKeys)).toBe("Project Settings › Advanced");
  });

  test("billing pages are offered only where billing is on", () => {
    render(<DashboardCommandPalette />);
    search("invoices");

    expect(
      screen.queryByTestId(pageOptionTestId(PageMap.SETTINGS_BILLING_INVOICES)),
    ).not.toBeInTheDocument();

    cleanup();
    isBillingEnabled = true;
    render(<DashboardCommandPalette />);
    search("invoices");

    const invoices: string = pageOptionTestId(
      PageMap.SETTINGS_BILLING_INVOICES,
    );
    expect(optionTestIds()[0]).toBe(invoices);
    expect(breadcrumbOf(invoices)).toBe(
      "Project Settings › Billing and Invoices",
    );
  });

  test("Monitor Groups is offered only when the project has them turned on", () => {
    render(<DashboardCommandPalette />);
    search("monitor groups");

    expect(
      screen.queryByTestId(pageOptionTestId(PageMap.MONITOR_GROUPS)),
    ).not.toBeInTheDocument();

    cleanup();
    getCurrentProjectMock.mockReturnValue({
      isFeatureFlagMonitorGroupsEnabled: true,
    });
    render(<DashboardCommandPalette />);
    search("monitor groups");

    expect(optionTestIds()[0]).toBe(pageOptionTestId(PageMap.MONITOR_GROUPS));
  });

  test("a stored project that cannot be read leaves Monitor Groups out, and Search still works", () => {
    getCurrentProjectMock.mockImplementation(() => {
      throw new Error("Unreadable project in storage");
    });
    render(<DashboardCommandPalette />);
    search("api keys");

    expect(optionTestIds()[0]).toBe(pageOptionTestId(PageMap.SETTINGS_APIKEYS));
  });

  test("without a project only your own profile pages are offered", () => {
    getCurrentProjectIdMock.mockReturnValue(null);
    render(<DashboardCommandPalette />);

    search("api keys");
    expect(
      screen.queryByTestId(pageOptionTestId(PageMap.SETTINGS_APIKEYS)),
    ).not.toBeInTheDocument();

    fireEvent.change(screen.getByTestId("command-palette-input"), {
      target: { value: "two-factor" },
    });

    const twoFactor: string = pageOptionTestId(PageMap.USER_TWO_FACTOR_AUTH);
    expect(optionTestIds()[0]).toBe(twoFactor);
    expect(breadcrumbOf(twoFactor)).toBe("User Profile › Security");

    fireEvent.click(screen.getByTestId(twoFactor));
    expect(navigateMock).toHaveBeenCalledWith(
      new Route("/dashboard/user-profile/two-factor-auth"),
    );
  });

  test("a translated page is shown in the reader's language and still found by its English name", () => {
    navigationTranslations = {
      ...navigationTranslations,
      "API Keys": "API-Schlüssel",
      Advanced: "Erweitert",
      "navbar.items.projectSettingsTitle": "Projekteinstellungen",
    };
    render(<DashboardCommandPalette />);
    search("api keys");

    const apiKeys: string = pageOptionTestId(PageMap.SETTINGS_APIKEYS);
    expect(optionTestIds()[0]).toBe(apiKeys);
    expect(screen.getByTestId(apiKeys)).toHaveTextContent("API-Schlüssel");
    // The products menu's own name starts the breadcrumb.
    expect(breadcrumbOf(apiKeys)).toBe("Projekteinstellungen › Erweitert");

    fireEvent.change(screen.getByTestId("command-palette-input"), {
      target: { value: "schlüssel" },
    });
    expect(optionTestIds()).toContain(apiKeys);
  });

  test("a re-render while Search is open keeps the page rows; new rights rebuild them", () => {
    getAllPermissionsMock.mockReturnValue([Permission.ProjectMember]);
    const view: ReturnType<typeof render> = render(<DashboardCommandPalette />);
    // Nothing is built while Search is closed.
    expect(pageSearchAreasBuilds).toBe(0);

    search("delete project");

    const action: string = "command-palette-option-page-action-delete-project";
    expect(pageSearchAreasBuilds).toBe(1);
    expect(optionTestIds()).not.toContain(action);

    view.rerender(<DashboardCommandPalette />);
    expect(pageSearchAreasBuilds).toBe(1);

    // The rights arrive while Search is open: Delete Project is offered.
    getAllPermissionsMock.mockReturnValue([Permission.ProjectOwner]);
    view.rerender(<DashboardCommandPalette />);
    expect(pageSearchAreasBuilds).toBe(2);
    expect(optionTestIds()[0]).toBe(action);
  });

  test("after a project switch, a page opens in the project now open", () => {
    const view: ReturnType<typeof render> = render(<DashboardCommandPalette />);
    search("api keys");

    getCurrentProjectIdMock.mockReturnValue(new ObjectID("project-b"));
    view.rerender(<DashboardCommandPalette />);
    fireEvent.click(
      screen.getByTestId(pageOptionTestId(PageMap.SETTINGS_APIKEYS)),
    );

    expect(navigateMock).toHaveBeenCalledWith(
      new Route("/dashboard/project-b/settings/api-keys"),
    );
  });
});

describe("dashboard Cmd/Ctrl+K ownership with the products menu mounted", () => {
  test.each([
    ["Cmd+K", { key: "k", metaKey: true }],
    ["Ctrl+K", { key: "k", ctrlKey: true }],
  ] as Array<[string, KeyboardEventInit]>)(
    "%s opens Search only",
    (_label: string, chord: KeyboardEventInit) => {
      renderDashboardChrome();

      pressChord(chord);

      expect(palette()).toBeInTheDocument();
      expect(productsMenu()).not.toBeInTheDocument();
      expect(screen.getAllByRole("dialog")).toHaveLength(1);
    },
  );

  test("the Products button still opens Products without advertising Cmd/Ctrl+K", () => {
    renderDashboardChrome();

    fireEvent.click(screen.getByRole("button", { name: /Products/i }));

    const dialog: HTMLElement = screen.getByRole("dialog", {
      name: "Products menu",
    });
    expect(palette()).not.toBeInTheDocument();
    expect(screen.getAllByRole("dialog")).toHaveLength(1);

    /*
     * The dashboard surrendered this chord to Search, so Products must not
     * leave either the visible keycaps or their screen-reader label behind.
     */
    const commandKKeycaps: HTMLElement[] = Array.from(
      dialog.querySelectorAll<HTMLElement>("kbd"),
    ).filter((keycap: HTMLElement): boolean => {
      return keycap.textContent === "K";
    });
    expect(commandKKeycaps).toHaveLength(0);
    expect(dialog).not.toHaveTextContent(/(?:Command|Control) \+ K/);
  });

  test.each([
    ["Cmd+K", { key: "k", metaKey: true }],
    ["Ctrl+K", { key: "k", ctrlKey: true }],
  ] as Array<[string, KeyboardEventInit]>)(
    "%s replaces an open Products dialog with one Search dialog",
    (_label: string, chord: KeyboardEventInit) => {
      renderDashboardChrome();
      fireEvent.click(screen.getByRole("button", { name: /Products/i }));

      const productsDialog: HTMLElement = screen.getByRole("dialog", {
        name: "Products menu",
      });
      // Named by its label, the placeholder's words without the "…" (#7486).
      const productsSearch: HTMLElement = screen.getByRole("combobox", {
        name: "Search products",
      });
      expect(productsDialog).toBeInTheDocument();
      expect(document.activeElement).toBe(productsSearch);

      // Real keystrokes originate in the focused Products search input.
      fireEvent.keyDown(productsSearch, chord);

      expect(productsMenu()).not.toBeInTheDocument();
      expect(palette()).toBeInTheDocument();
      expect(screen.getAllByRole("dialog")).toHaveLength(1);
    },
  );
});

describe("DashboardCommandPalette theme actions", () => {
  /*
   * The theme from the keyboard: the switch to the other theme, always, and
   * the way back to the system theme - the user menu's System - while
   * Light or Dark is picked.
   */
  const TOGGLE: string = "command-palette-option-action-toggle-theme";
  const SYSTEM: string = "command-palette-option-action-system-theme";

  const searchFor: (query: string) => void = (query: string): void => {
    if (!palette()) {
      pressChord({ key: "k", metaKey: true });
    }

    fireEvent.change(screen.getByTestId("command-palette-input"), {
      target: { value: query },
    });
  };

  const isPageDark: () => boolean = (): boolean => {
    return document.documentElement.classList.contains("dark");
  };

  beforeEach(() => {
    window.localStorage.clear();
    RememberedChoice.clearHeldForThisPage();
    document.documentElement.removeAttribute("class");
    ThemeUtil.initialize();
  });

  afterEach(() => {
    window.localStorage.clear();
    document.documentElement.removeAttribute("class");
  });

  test("a browser that follows its device is offered the switch to the other theme only", () => {
    render(<DashboardCommandPalette />);
    searchFor("theme");

    expect(screen.getByTestId(TOGGLE)).toHaveTextContent(
      "Switch to dark theme",
    );
    expect(screen.queryByTestId(SYSTEM)).not.toBeInTheDocument();
  });

  test("the switch picks the other theme; then the way back to the system theme is offered, and takes it", () => {
    render(<DashboardCommandPalette />);
    searchFor("theme");

    fireEvent.click(screen.getByTestId(TOGGLE));

    expect(isPageDark()).toBe(true);
    expect(window.localStorage.getItem(THEME_STORAGE_KEY)).toBe(
      ThemePreference.Dark,
    );

    searchFor("theme");

    expect(screen.getByTestId(TOGGLE)).toHaveTextContent(
      "Switch to light theme",
    );
    expect(screen.getByTestId(SYSTEM)).toHaveTextContent(
      "Switch to system theme",
    );

    fireEvent.click(screen.getByTestId(SYSTEM));

    expect(window.localStorage.getItem(THEME_STORAGE_KEY)).toBe(
      ThemePreference.System,
    );
    // jsdom's device says nothing about its theme: the light one.
    expect(isPageDark()).toBe(false);

    searchFor("theme");
    expect(screen.queryByTestId(SYSTEM)).not.toBeInTheDocument();
  });

  test.each(["system", "device", "auto"])(
    "%p finds the way back to the system theme",
    (query: string) => {
      window.localStorage.setItem(THEME_STORAGE_KEY, ThemePreference.Light);
      ThemeUtil.initialize();
      render(<DashboardCommandPalette />);
      searchFor(query);

      expect(screen.getByTestId(SYSTEM)).toBeInTheDocument();
    },
  );
});

describe("DashboardCommandPalette global toggle event", () => {
  test("the COMMAND_PALETTE_TOGGLE event toggles the palette", () => {
    render(<DashboardCommandPalette />);
    expect(palette()).toBeNull();

    act((): void => {
      GlobalEvents.dispatchEvent(EventName.COMMAND_PALETTE_TOGGLE);
    });
    expect(palette()).toBeInTheDocument();

    act((): void => {
      GlobalEvents.dispatchEvent(EventName.COMMAND_PALETTE_TOGGLE);
    });
    expect(palette()).toBeNull();
  });
});

describe("DashboardCommandPalette listener cleanup", () => {
  test("unmounting removes every document keydown listener it added, same references", () => {
    const addSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
      document,
      "addEventListener",
    );
    const removeSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
      document,
      "removeEventListener",
    );

    try {
      const view: ReturnType<typeof render> = render(
        <DashboardCommandPalette />,
      );

      const addedKeydownListeners: Array<unknown> = addSpy.mock.calls
        .filter((call: Array<unknown>): boolean => {
          return call[0] === "keydown";
        })
        .map((call: Array<unknown>): unknown => {
          return call[1];
        });

      // The host claims the chord at the document level while mounted.
      expect(addedKeydownListeners.length).toBeGreaterThanOrEqual(1);

      view.unmount();

      const removedKeydownListeners: Array<unknown> = removeSpy.mock.calls
        .filter((call: Array<unknown>): boolean => {
          return call[0] === "keydown";
        })
        .map((call: Array<unknown>): unknown => {
          return call[1];
        });

      /*
       * Every added listener must be removed with the SAME function
       * reference — an inline re-created arrow in the cleanup would leave
       * the original behind and stack a listener per mount.
       */
      for (const listener of addedKeydownListeners) {
        expect(removedKeydownListeners).toContain(listener);
      }

      // And a chord after unmount reaches nothing.
      pressChord({ key: "k", metaKey: true });
      expect(palette()).toBeNull();
    } finally {
      addSpy.mockRestore();
      removeSpy.mockRestore();
    }
  });
});

/*
 * "Switch to Acme Staging" reloads the app in the other project. While the
 * page shown holds unsaved work - a dashboard being edited (issue #7173) -
 * the switch asks first, through the page, before anything switches: Keep
 * Editing leaves the open project as it was.
 */
describe("DashboardCommandPalette project switch while a page holds unsaved work", () => {
  const projectNamed: (id: string, name: string) => Project = (
    id: string,
    name: string,
  ): Project => {
    const project: Project = new Project();
    project._id = id;
    project.name = name;
    return project;
  };

  const switchToStaging: (
    onProjectSelected: (project: Project) => void,
  ) => void = (onProjectSelected: (project: Project) => void): void => {
    getCurrentProjectIdMock.mockReturnValue(new ObjectID("project-a"));
    render(
      <DashboardCommandPalette
        projects={[
          projectNamed("project-a", "Acme Production"),
          projectNamed("project-b", "Acme Staging"),
        ]}
        onProjectSelected={onProjectSelected}
      />,
    );
    pressChord({ key: "k", metaKey: true });
    fireEvent.change(screen.getByTestId("command-palette-input"), {
      target: { value: "Acme Staging" },
    });
    fireEvent.click(
      screen.getByTestId("command-palette-option-project-switch-project-b"),
    );
  };

  afterEach(() => {
    LeaveGuard.reset();
  });

  test("with nothing unsaved, switches at once", () => {
    const selected: Array<string> = [];

    switchToStaging((project: Project) => {
      selected.push(project.name || "");
    });

    expect(selected).toEqual(["Acme Staging"]);
    expect(palette()).toBeNull();
  });

  test("with unsaved work, asks first; Keep Editing switches nothing, Discard Changes switches", () => {
    const selected: Array<string> = [];
    const asked: Array<LeavePageFunction> = [];

    LeaveGuard.hold((leave: LeavePageFunction) => {
      asked.push(leave);
    });

    switchToStaging((project: Project) => {
      selected.push(project.name || "");
    });

    expect(asked).toHaveLength(1);
    expect(selected).toEqual([]);
    // The palette makes way for the page's question.
    expect(palette()).toBeNull();

    asked[0]!();

    expect(selected).toEqual(["Acme Staging"]);
  });
});

describe("DashboardCommandPalette and the products a project hides (#6814)", () => {
  afterEach(() => {
    ProjectProducts.reset();
  });

  test("a hidden product is not listed while browsing, a pinned product is, and Search still finds and opens hidden products", () => {
    getCurrentProjectIdMock.mockReturnValue(new ObjectID("project-a"));
    const monitors: string =
      "command-palette-option-nav-dashboard-projectid-monitors";
    const kubernetes: string =
      "command-palette-option-nav-dashboard-projectid-kubernetes";

    // Essentials (and pinned non-essentials) are listed while browsing.
    ProjectProducts.setAnswer("project-a", {
      ...getEmptyProjectProductsAnswer(),
      pinned: [ProductKey.Kubernetes],
    });
    const shown: ReturnType<typeof render> = render(
      <DashboardCommandPalette />,
    );
    pressChord({ key: "k", metaKey: true });
    expect(screen.getByTestId(monitors)).toBeInTheDocument();
    expect(screen.getByTestId(kubernetes)).toHaveTextContent("Kubernetes");
    shown.unmount();

    ProjectProducts.setAnswer("project-a", {
      ...getEmptyProjectProductsAnswer(),
      hidden: [ProductKey.Kubernetes, ProductKey.Monitors],
      pinned: [ProductKey.Kubernetes],
    });
    render(<DashboardCommandPalette />);
    pressChord({ key: "k", metaKey: true });
    expect(screen.queryByTestId(monitors)).toBeNull();
    expect(screen.queryByTestId(kubernetes)).toBeNull();

    const input: HTMLElement = screen.getByTestId("command-palette-input");
    fireEvent.change(input, { target: { value: "k8s" } });
    expect(screen.getAllByRole("option")[0]).toHaveTextContent("Kubernetes");
    fireEvent.keyDown(input, { key: "Enter" });

    expect(navigateMock).toHaveBeenCalledWith(
      new Route("/dashboard/project-a/kubernetes"),
    );
  });

  test("0-result Products modal search bridges directly into Cmd+K prefilled with the query (#11668)", () => {
    getCurrentProjectIdMock.mockReturnValue(new ObjectID("project-a"));
    renderDashboardChrome();

    fireEvent.click(screen.getByRole("button", { name: /Products/i }));
    const productsDialog: HTMLElement = screen.getByRole("dialog", {
      name: "Products menu",
    });

    const productsSearch: HTMLElement = screen.getByRole("combobox", {
      name: "Search products",
    });
    fireEvent.change(productsSearch, { target: { value: "Delete Project" } });

    const bridgeButton: HTMLElement = screen.getByTestId(
      "navbar-menu-search-all-button",
    );
    expect(productsDialog).toContainElement(bridgeButton);
    expect(bridgeButton).toHaveTextContent(
      'Search all pages, settings & records for "Delete Project"',
    );

    fireEvent.click(bridgeButton);

    // Products modal closes and Cmd+K opens prefilled with "Delete Project".
    expect(screen.queryByRole("dialog", { name: "Products menu" })).toBeNull();
    expect(palette()).toBeInTheDocument();
    expect(screen.getByTestId("command-palette-input")).toHaveValue(
      "Delete Project",
    );

    // Matching page result is immediately shown in the command palette.
    const dangerZoneOption: HTMLElement = screen.getByTestId(
      `command-palette-option-${slugifyPaletteCommandId(
        "page",
        RouteMap[PageMap.SETTINGS_DANGERZONE]!.toString(),
      )}`,
    );
    expect(dangerZoneOption).toHaveTextContent("Delete Project");
  });

  test("Products modal continuously shows the Cmd+K search footer even while products match (#11991)", () => {
    getCurrentProjectIdMock.mockReturnValue(new ObjectID("project-a"));
    renderDashboardChrome();

    fireEvent.click(screen.getByRole("button", { name: /Products/i }));
    const productsSearch: HTMLElement = screen.getByRole("combobox", {
      name: "Search products",
    });

    // Hidden when empty.
    expect(screen.queryByTestId("navbar-menu-search-footer")).toBeNull();

    // Typing "Logs" matches a product AND still renders the continuous Cmd+K bridge footer.
    fireEvent.change(productsSearch, { target: { value: "Logs" } });
    const footerButton: HTMLElement = screen.getByTestId(
      "navbar-menu-search-footer-button",
    );
    expect(footerButton).toHaveTextContent('Search everything for "Logs"');

    fireEvent.click(footerButton);
    expect(screen.queryByRole("dialog", { name: "Products menu" })).toBeNull();
    expect(palette()).toBeInTheDocument();
    expect(screen.getByTestId("command-palette-input")).toHaveValue("Logs");
  });
});

/*
 * Where the server sends its people for help (Admin Dashboard > Settings >
 * Help and Support, #10865 and #10866): Search offers Give feedback only
 * where the server offers it, and the products menu ends with OneUptime's
 * GitHub only while its admins keep it.
 */
describe("Search and the products menu follow the server's help and support settings", () => {
  const GIVE_FEEDBACK: string = "command-palette-option-action-give-feedback";

  const searchFor: (query: string) => void = (query: string): void => {
    pressChord({ key: "k", metaKey: true });
    fireEvent.change(screen.getByTestId("command-palette-input"), {
      target: { value: query },
    });
  };

  const gitHubLinksIn: (element: HTMLElement) => Array<string> = (
    element: HTMLElement,
  ): Array<string> => {
    return Array.from(element.querySelectorAll("a[href]"))
      .map((link: Element): string => {
        return link.getAttribute("href") || "";
      })
      .filter((href: string): boolean => {
        return href.includes("github.com");
      });
  };

  afterEach(() => {
    ProductFeedback.setSettings(null);
    forgetHelpAndSupport();
  });

  test("Give feedback is found where the server offers it", () => {
    ProductFeedback.setSettings({ isOn: true, isAskingMe: true });
    render(<DashboardCommandPalette />);
    searchFor("feedback");

    expect(screen.getByTestId(GIVE_FEEDBACK)).toBeInTheDocument();
  });

  test("Give feedback is not found where the server's admins hid it, or sent it to an address the server cannot email yet", () => {
    ProductFeedback.setSettings({
      isOn: true,
      isAskingMe: true,
      isGiveFeedbackOffered: false,
    });
    render(<DashboardCommandPalette />);
    searchFor("feedback");

    expect(screen.queryByTestId(GIVE_FEEDBACK)).toBeNull();
  });

  test("Search finds the Mobile Apps page where the server offers the app, and not where its admins took it away", () => {
    getCurrentProjectIdMock.mockReturnValue(new ObjectID("project-a"));
    const mobileApps: string = `command-palette-option-${slugifyPaletteCommandId(
      "page",
      RouteMap[PageMap.SETTINGS_MOBILE_APPS]!.toString(),
    )}`;

    const shown: ReturnType<typeof render> = render(
      <DashboardCommandPalette />,
    );
    searchFor("mobile apps");
    expect(screen.getByTestId(mobileApps)).toHaveTextContent("Mobile Apps");
    shown.unmount();

    setSignedInHelpAndSupport(
      helpAndSupportWith({
        [HelpItem.MobileApp]: { choice: HelpChoice.Hidden, value: null },
      }),
    );
    render(<DashboardCommandPalette />);
    searchFor("mobile apps");
    expect(screen.queryByTestId(mobileApps)).toBeNull();
  });

  test("the products menu ends with Report a bug or request a feature, on OneUptime's GitHub, by default", () => {
    renderDashboardChrome();
    fireEvent.click(screen.getByRole("button", { name: /Products/i }));

    const menu: HTMLElement = screen.getByRole("dialog", {
      name: "Products menu",
    });

    expect(menu).toHaveTextContent("navbar.moreFooter.title");
    expect(gitHubLinksIn(menu)).toEqual([ONEUPTIME_REPORT_ISSUE_URL]);
  });

  test("where the server's admins took OneUptime's GitHub away, the products menu has no GitHub link", () => {
    setSignedInHelpAndSupport(
      helpAndSupportWith({
        [HelpItem.GitHub]: { choice: HelpChoice.Hidden, value: null },
      }),
    );
    renderDashboardChrome();
    fireEvent.click(screen.getByRole("button", { name: /Products/i }));

    const menu: HTMLElement = screen.getByRole("dialog", {
      name: "Products menu",
    });

    expect(menu).not.toHaveTextContent("navbar.moreFooter.title");
    expect(gitHubLinksIn(menu)).toEqual([]);
    // The menu itself is all there.
    expect(
      screen.getByRole("combobox", { name: "Search products" }),
    ).toBeInTheDocument();
  });
});
