import "@testing-library/jest-dom";
import {
  afterEach,
  beforeAll,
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
import Monitor from "../../../Models/DatabaseModels/Monitor";
import Project from "../../../Models/DatabaseModels/Project";
import ObjectID from "../../../Types/ObjectID";
import { ThemePreference } from "../../../Types/Theme/ThemePreference";
import DashboardCommandPalette from "../../../../App/FeatureSet/Dashboard/src/Components/CommandPalette/DashboardCommandPalette";
import {
  readRecentRecords,
  writeRecentRecord,
} from "../../../../App/FeatureSet/Dashboard/src/Components/CommandPalette/RecentRecords";
import ThemeUtil from "../../../UI/Utils/Theme";

const navigateMock: MockFunction = getJestMockFunction();
const getListMock: MockFunction = getJestMockFunction();
const getCurrentProjectIdMock: MockFunction = getJestMockFunction();
const getCurrentProjectMock: MockFunction = getJestMockFunction();
const fetchGlobalVarsMock: MockFunction = getJestMockFunction();
const changeLanguageMock: MockFunction = getJestMockFunction();
const loadLanguagesMock: MockFunction = getJestMockFunction();
const saveUserLanguageMock: MockFunction = getJestMockFunction();
const fetchGlossaryMock: MockFunction = getJestMockFunction();

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (key: string, defaultValue?: string): string => {
          return defaultValue ?? key;
        },
        i18n: {
          language: "en",
          resolvedLanguage: "en",
          loadLanguages: (...args: Array<unknown>) => {
            return loadLanguagesMock(...args);
          },
          changeLanguage: (...args: Array<unknown>) => {
            return changeLanguageMock(...args);
          },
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
      getCurrentRoute: () => {
        return {
          toString: () => {
            return "/dashboard/proj-a/home";
          },
        };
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
      getCurrentProject: () => {
        return getCurrentProjectMock();
      },
    },
  };
});

jest.mock("../../../UI/Utils/Permission", () => {
  return {
    __esModule: true,
    default: {
      getAllPermissions: () => {
        return [];
      },
      getProjectPermissions: () => {
        return null;
      },
    },
  };
});

jest.mock("../../../UI/Utils/User", () => {
  return {
    __esModule: true,
    default: {
      isMasterAdmin: () => {
        return true;
      },
    },
  };
});

jest.mock("../../../UI/Utils/UserLanguage", () => {
  return {
    __esModule: true,
    default: {
      saveSignedInUserLanguage: (...args: Array<unknown>) => {
        return saveUserLanguageMock(...args);
      },
    },
  };
});

jest.mock("../../../UI/Utils/GlobalConfig", () => {
  return {
    __esModule: true,
    default: {
      fetchVars: () => {
        return fetchGlobalVarsMock();
      },
    },
  };
});

jest.mock("../../../UI/Utils/Glossary", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "../../../UI/Utils/Glossary",
  ) as Record<string, unknown>;
  return {
    ...actual,
    fetchGlossaryEntries: () => {
      return fetchGlossaryMock();
    },
  };
});

const PROJECT_A_ID: string = "b7000000-0000-4000-8000-0000000000a1";
const PROJECT_B_ID: string = "b7000000-0000-4000-8000-0000000000a2";

beforeAll(() => {
  Element.prototype.scrollIntoView = (): void => {};
  Object.defineProperty(window, "matchMedia", {
    configurable: true,
    writable: true,
    value: (query: string): MediaQueryList => {
      return {
        media: query,
        matches: false,
        addEventListener: (): void => {},
        removeEventListener: (): void => {},
      } as unknown as MediaQueryList;
    },
  });
});

beforeEach(() => {
  jest.useFakeTimers();
  window.localStorage.clear();
  document.documentElement.removeAttribute("class");
  ThemeUtil.initialize();

  navigateMock.mockReset();
  getListMock.mockReset();
  getListMock.mockResolvedValue({ data: [], count: 0 } as never);
  getCurrentProjectIdMock.mockReturnValue(new ObjectID(PROJECT_A_ID));
  const projectA: Project = new Project();
  projectA._id = PROJECT_A_ID;
  projectA.name = "Alpha Project";
  getCurrentProjectMock.mockReturnValue(projectA);
  fetchGlobalVarsMock.mockResolvedValue({
    disableUserProjectCreation: false,
  } as never);
  loadLanguagesMock.mockResolvedValue(undefined as never);
  changeLanguageMock.mockResolvedValue(undefined as never);
  saveUserLanguageMock.mockResolvedValue(undefined as never);
  fetchGlossaryMock.mockResolvedValue([] as never);
});

afterEach(() => {
  cleanup();
  jest.clearAllTimers();
  jest.useRealTimers();
});

function openPalette(): void {
  act(() => {
    fireEvent.keyDown(document.body, { key: "k", ctrlKey: true });
  });
}

function typeQuery(value: string): void {
  act(() => {
    fireEvent.change(screen.getByTestId("command-palette-input"), {
      target: { value: value },
    });
  });
}

describe("RecentRecords storage", () => {
  test("persists recently opened entities scoped per project", () => {
    writeRecentRecord(PROJECT_A_ID, {
      id: "monitors-m1",
      title: "Checkout API",
      routePath: `/dashboard/${PROJECT_A_ID}/monitors/m1`,
      kindTitle: "Monitors",
    });

    expect(readRecentRecords(PROJECT_A_ID)).toHaveLength(1);
    expect(readRecentRecords(PROJECT_A_ID)[0]?.title).toBe("Checkout API");
    expect(readRecentRecords(PROJECT_B_ID)).toEqual([]);
  });
});

describe("DashboardCommandPalette craft & provider memoization (#11990)", () => {
  test("memoizes searchProviders so async glossary updates do NOT re-fire live entity search requests", async () => {
    let resolveGlossary!: (entries: Array<unknown>) => void;
    fetchGlossaryMock.mockReturnValue(
      new Promise((resolve: (entries: Array<unknown>) => void) => {
        resolveGlossary = resolve;
      }) as never,
    );

    render(<DashboardCommandPalette />);
    openPalette();
    typeQuery("checkout");

    // Advance past debounce (200ms) so providers run once
    await act(async () => {
      jest.advanceTimersByTime(250);
      await Promise.resolve();
    });

    const callsAfterInitialSearch: number = getListMock.mock.calls.length;
    expect(callsAfterInitialSearch).toBeGreaterThan(0);

    // Now resolve glossaryEntries asynchronously (triggering a DashboardCommandPalette re-render)
    await act(async () => {
      resolveGlossary([
        {
          slug: "slo",
          term: "SLO",
          definition: "Service Level Objective",
        },
      ]);
      await Promise.resolve();
      jest.advanceTimersByTime(300);
      await Promise.resolve();
    });

    // Memoized searchProviders must NOT have reset debounce or re-fired live requests
    expect(getListMock.mock.calls.length).toBe(callsAfterInitialSearch);
  });

  test("opening a searched entity persists it to project-scoped Recents on next open", async () => {
    const monitor: Monitor = new Monitor();
    monitor._id = "b7000000-0000-4000-8000-000000000111";
    monitor.name = "Checkout API";

    getListMock.mockImplementation(((args: { modelType: unknown }) => {
      if (args.modelType === Monitor) {
        return Promise.resolve({ data: [monitor], count: 1 });
      }
      return Promise.resolve({ data: [], count: 0 });
    }) as never);

    render(<DashboardCommandPalette />);
    openPalette();
    typeQuery("checkout");

    await act(async () => {
      jest.advanceTimersByTime(250);
      await Promise.resolve();
    });

    const resultRow: HTMLElement = screen.getByTestId(
      `command-palette-option-monitors-monitors-${monitor.id!.toString()}`,
    );
    act(() => {
      fireEvent.click(resultRow);
    });

    expect(readRecentRecords(PROJECT_A_ID)).toEqual([
      expect.objectContaining({
        title: "Checkout API",
        routePath: `/dashboard/${PROJECT_A_ID}/monitors/${monitor.id!.toString()}`,
      }),
    ]);

    // Re-open palette with empty query -> Checkout API appears in Recents!
    openPalette();
    expect(screen.getByText("Checkout API")).toBeInTheDocument();
  });

  test("offers Theme: Light / Dark / System, Switch Language, and Create New Project quick commands", async () => {
    const onCreateProject: MockFunction = getJestMockFunction();

    render(<DashboardCommandPalette onCreateProject={onCreateProject} />);

    // Let GlobalConfigUtil.fetchVars resolve
    await act(async () => {
      await Promise.resolve();
    });

    openPalette();

    // Theme: Dark
    typeQuery("Theme: Dark");
    act(() => {
      fireEvent.click(
        screen.getByTestId("command-palette-option-action-theme-dark"),
      );
    });
    expect(ThemeUtil.getPreference()).toBe(ThemePreference.Dark);

    // Theme: Light
    openPalette();
    typeQuery("Theme: Light");
    act(() => {
      fireEvent.click(
        screen.getByTestId("command-palette-option-action-theme-light"),
      );
    });
    expect(ThemeUtil.getPreference()).toBe(ThemePreference.Light);

    // Theme: System
    openPalette();
    typeQuery("Theme: System");
    act(() => {
      fireEvent.click(
        screen.getByTestId("command-palette-option-action-theme-system"),
      );
    });
    expect(ThemeUtil.getPreference()).toBe(ThemePreference.System);

    // Switch Language (German)
    openPalette();
    typeQuery("Deutsch");
    await act(async () => {
      fireEvent.click(
        screen.getByTestId("command-palette-option-action-switch-language-de"),
      );
      await Promise.resolve();
    });
    expect(changeLanguageMock).toHaveBeenCalledWith("de");

    // Create New Project
    openPalette();
    typeQuery("Create New Project");
    act(() => {
      fireEvent.click(
        screen.getByTestId("command-palette-option-action-create-project"),
      );
    });
    expect(onCreateProject).toHaveBeenCalledTimes(1);
  });
});
