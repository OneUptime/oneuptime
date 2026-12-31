import "@testing-library/jest-dom";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import fs from "fs";
import i18next, { createInstance, i18n } from "i18next";
import path from "path";
import React, { ReactElement } from "react";
import { I18nextProvider, initReactI18next } from "react-i18next";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import { JSONObject, ObjectType } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * Regression tests for Public Dashboard visitor UX (#11680):
 *  - Full Screen requests fullscreen on the outer page wrapper so the
 *    sticky toolbar (time range, variables, auto-refresh, theme, language,
 *    and Exit Full Screen) stays visible and usable in fullscreen.
 *  - View-config failures surface real 404 / 403 / 500-network error pages
 *    with a branded Retry button instead of flattening every error to
 *    "Dashboard not found".
 *  - Toolbar labels are localized across all 18 locales, and LanguageSwitcher
 *    lets visitors switch languages live and persists the pick in storage.
 */

const apiPostMock: MockFunction = getJestMockFunction();

jest.mock("../../../../App/FeatureSet/PublicDashboard/src/Utils/API", () => {
  return {
    __esModule: true,
    default: {
      post: (...args: Array<unknown>): unknown => {
        return apiPostMock(...args);
      },
      getDefaultHeaders: (): Record<string, string> => {
        return {};
      },
      getFriendlyErrorMessage: (err: unknown): string => {
        if (err instanceof HTTPErrorResponse) {
          return err.message || "Server Error";
        }
        return err instanceof Error ? err.message : String(err);
      },
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Metrics/Utils/Metrics",
  () => {
    return {
      __esModule: true,
      default: {
        loadAllMetricsTypes: async (): Promise<{
          metricTypes: Array<unknown>;
        }> => {
          return { metricTypes: [] };
        },
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/PublicDashboard/src/Components/DashboardCanvas",
  () => {
    return {
      __esModule: true,
      default: (): ReactElement => {
        return <div data-testid="mock-dashboard-canvas" />;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/PublicDashboard/src/Components/ThemeMenu",
  () => {
    return {
      __esModule: true,
      default: (): ReactElement => {
        return <div data-testid="mock-theme-menu" />;
      },
    };
  },
);

// The widgets' words, from the Dashboard's own files, without importing 5 MB.
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Utils/I18nLocaleLoader",
  () => {
    const { readDashboardLocale: readLocaleFile } = jest.requireActual(
      "../../Helpers/DashboardLocales",
    ) as { readDashboardLocale: (language: string) => Record<string, string> };

    return {
      __esModule: true,
      isLazyLoadableLanguageCode: (language: string): boolean => {
        return language !== "en";
      },
      loadLocale: async (
        language: string,
      ): Promise<{
        resource: Record<string, string>;
        noBreakSpacesSet: boolean;
      }> => {
        return { resource: readLocaleFile(language), noBreakSpacesSet: true };
      },
    };
  },
);

jest.mock("../../../UI/Components/Date/RangeStartAndEndDateView", () => {
  return {
    __esModule: true,
    default: (): ReactElement => {
      return <div data-testid="mock-time-range-picker">Past 1 hour</div>;
    },
  };
});

import DashboardViewPage from "../../../../App/FeatureSet/PublicDashboard/src/Pages/DashboardView/DashboardViewPage";
import { PUBLIC_FULLSCREEN_BUTTON_TEST_ID } from "../../../../App/FeatureSet/PublicDashboard/src/Pages/DashboardView/DashboardToolbarCopy";
import {
  PUBLIC_DASHBOARD_HEADER_TEST_ID,
  PUBLIC_DASHBOARD_PAGE_TEST_ID,
  PUBLIC_DASHBOARD_TOOLBAR_TEST_ID,
} from "../../../../App/FeatureSet/PublicDashboard/src/Pages/DashboardView/DashboardViewLayout";
import {
  ERROR_PAGE_DESCRIPTION_TEST_ID,
  ERROR_PAGE_TITLE_TEST_ID,
  ERROR_PAGE_TRY_AGAIN_TEST_ID,
  FORBIDDEN_COPY,
  LOAD_FAILED_COPY,
  NOT_FOUND_COPY,
} from "../../../../App/FeatureSet/PublicDashboard/src/Components/PublicDashboardCopy";
import {
  LANGUAGE_SWITCHER_BUTTON_TEST_ID,
  LANGUAGE_SWITCHER_TEST_ID,
  getLanguageChoiceTestId,
} from "../../../../App/FeatureSet/PublicDashboard/src/Components/LanguageSwitcher";
// The page's own set-up, which the language switcher switches.
import "../../../../App/FeatureSet/PublicDashboard/src/Utils/i18n";
import { PUBLIC_DASHBOARD_LANGUAGE_STORAGE_KEY } from "../../../Types/Dashboard/DashboardLanguage";
import { readDashboardLocale } from "../../Helpers/DashboardLocales";

const DASHBOARD_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);

const LOCALES_DIR: string = path.resolve(
  __dirname,
  "../../../../App/FeatureSet/PublicDashboard/src/Locales",
);

const readLocale: (lang: string) => Record<string, string> = (
  lang: string,
): Record<string, string> => {
  return JSON.parse(
    fs.readFileSync(path.join(LOCALES_DIR, `${lang}.json`), "utf8"),
  ) as Record<string, string>;
};

const createI18nForTest: (initialLang: string) => Promise<i18n> = async (
  initialLang: string,
): Promise<i18n> => {
  const instance: i18n = createInstance();

  await instance.use(initReactI18next).init({
    lng: initialLang,
    fallbackLng: "en",
    resources: {
      en: { translation: readLocale("en") },
      de: { translation: readLocale("de") },
      fr: { translation: readLocale("fr") },
    },
    keySeparator: false,
    nsSeparator: false,
    interpolation: { escapeValue: false },
  });

  return instance;
};

const successDashboardResponse: () => HTTPResponse<JSONObject> =
  (): HTTPResponse<JSONObject> => {
    return new HTTPResponse<JSONObject>(
      200,
      {
        name: "Production API",
        pageTitle: "Production API",
        pageDescription: "Live SLO overview",
        dashboardViewConfig: {
          _type: ObjectType.DashboardViewConfig,
          components: [
            {
              _type: ObjectType.DashboardComponent,
              componentType: "Text",
              id: "widget-1",
              topInDashboardUnits: 0,
              leftInDashboardUnits: 0,
              widthInDashboardUnits: 6,
              heightInDashboardUnits: 3,
              arguments: { text: "Healthy" },
            },
          ],
          heightInDashboardUnits: 6,
        },
      },
      {},
    );
  };

beforeEach(() => {
  apiPostMock.mockReset();
  window.localStorage.clear();
  Object.defineProperty(document, "fullscreenElement", {
    configurable: true,
    writable: true,
    value: null,
  });
});

afterEach(() => {
  cleanup();
  window.localStorage.clear();
  jest.restoreAllMocks();
});

describe("Public Dashboard Full Screen mode", () => {
  test("fullscreens the outer container with sticky toolbar and Exit Full Screen control", async () => {
    apiPostMock.mockResolvedValue(successDashboardResponse());

    const i18nInstance: i18n = await createI18nForTest("en");

    await act(async () => {
      render(
        <I18nextProvider i18n={i18nInstance}>
          <DashboardViewPage dashboardId={DASHBOARD_ID} />
        </I18nextProvider>,
      );
    });

    const pageWrapper: HTMLElement = await screen.findByTestId(
      PUBLIC_DASHBOARD_PAGE_TEST_ID,
    );
    const header: HTMLElement = screen.getByTestId(
      PUBLIC_DASHBOARD_HEADER_TEST_ID,
    );
    const toolbar: HTMLElement = screen.getByTestId(
      PUBLIC_DASHBOARD_TOOLBAR_TEST_ID,
    );
    const timePicker: HTMLElement = screen.getByTestId(
      "mock-time-range-picker",
    );

    // Outer wrapper holds header, toolbar, time range picker, and canvas
    expect(pageWrapper.contains(header)).toBe(true);
    expect(pageWrapper.contains(toolbar)).toBe(true);
    expect(pageWrapper.contains(timePicker)).toBe(true);

    const requestFullscreenMock: MockFunction = getJestMockFunction();
    const exitFullscreenMock: MockFunction = getJestMockFunction();

    pageWrapper.requestFullscreen =
      requestFullscreenMock as unknown as typeof pageWrapper.requestFullscreen;
    document.exitFullscreen =
      exitFullscreenMock as unknown as typeof document.exitFullscreen;

    const fsButton: HTMLElement = screen.getByTestId(
      PUBLIC_FULLSCREEN_BUTTON_TEST_ID,
    );
    expect(fsButton).toHaveAttribute("aria-label", "Full Screen");

    // Clicking Full Screen calls requestFullscreen on the outer wrapper
    await act(async () => {
      fireEvent.click(fsButton);
    });
    expect(requestFullscreenMock).toHaveBeenCalledTimes(1);

    // Browser enters fullscreen -> header turns sticky and button reads Exit Full Screen
    await act(async () => {
      Object.defineProperty(document, "fullscreenElement", {
        configurable: true,
        writable: true,
        value: pageWrapper,
      });
      document.dispatchEvent(new Event("fullscreenchange"));
    });

    expect(pageWrapper).toHaveAttribute("data-fullscreen", "true");
    expect(header).toHaveClass("sticky");
    expect(fsButton).toHaveTextContent("Exit Full Screen");
    expect(fsButton).toHaveAttribute("aria-label", "Exit Full Screen");

    // Clicking Exit Full Screen calls document.exitFullscreen()
    await act(async () => {
      fireEvent.click(fsButton);
    });
    expect(exitFullscreenMock).toHaveBeenCalledTimes(1);
  });
});

describe("Public Dashboard distinct error states and Retry", () => {
  test("404 renders Dashboard Not Found without Retry", async () => {
    apiPostMock.mockResolvedValue(
      new HTTPErrorResponse(404, { message: "Not found" }, {}),
    );

    const i18nInstance: i18n = await createI18nForTest("en");

    await act(async () => {
      render(
        <I18nextProvider i18n={i18nInstance}>
          <DashboardViewPage dashboardId={DASHBOARD_ID} />
        </I18nextProvider>,
      );
    });

    expect(
      await screen.findByTestId(ERROR_PAGE_TITLE_TEST_ID),
    ).toHaveTextContent(NOT_FOUND_COPY.title);
    expect(screen.queryByTestId(ERROR_PAGE_TRY_AGAIN_TEST_ID)).toBeNull();
  });

  test("403 renders Access Denied with Retry button", async () => {
    apiPostMock.mockResolvedValue(
      new HTTPErrorResponse(403, { message: "Forbidden" }, {}),
    );

    const i18nInstance: i18n = await createI18nForTest("en");

    await act(async () => {
      render(
        <I18nextProvider i18n={i18nInstance}>
          <DashboardViewPage dashboardId={DASHBOARD_ID} />
        </I18nextProvider>,
      );
    });

    expect(
      await screen.findByTestId(ERROR_PAGE_TITLE_TEST_ID),
    ).toHaveTextContent(FORBIDDEN_COPY.title);
    expect(screen.getByTestId(ERROR_PAGE_TRY_AGAIN_TEST_ID)).toHaveTextContent(
      FORBIDDEN_COPY.tryAgain,
    );
  });

  test("500 / network error renders Could Not Load Dashboard and Retry recovers", async () => {
    apiPostMock
      .mockRejectedValueOnce(new Error("Gateway timeout"))
      .mockResolvedValueOnce(successDashboardResponse());

    const i18nInstance: i18n = await createI18nForTest("en");

    await act(async () => {
      render(
        <I18nextProvider i18n={i18nInstance}>
          <DashboardViewPage dashboardId={DASHBOARD_ID} />
        </I18nextProvider>,
      );
    });

    expect(
      await screen.findByTestId(ERROR_PAGE_TITLE_TEST_ID),
    ).toHaveTextContent(LOAD_FAILED_COPY.title);
    expect(
      screen.getByTestId(ERROR_PAGE_DESCRIPTION_TEST_ID),
    ).toHaveTextContent("Gateway timeout");

    await act(async () => {
      fireEvent.click(screen.getByTestId(ERROR_PAGE_TRY_AGAIN_TEST_ID));
    });

    await waitFor(() => {
      expect(screen.getByText("Production API")).toBeInTheDocument();
    });
    expect(apiPostMock).toHaveBeenCalledTimes(2);
  });
});

describe("Public Dashboard localized toolbar and LanguageSwitcher", () => {
  test("translates toolbar labels and switches language via LanguageSwitcher", async () => {
    apiPostMock.mockResolvedValue(successDashboardResponse());

    const german: Record<string, string> = readLocale("de");

    // The page's own instance: the one its switcher switches.
    await act(async () => {
      render(
        <I18nextProvider i18n={i18next}>
          <DashboardViewPage dashboardId={DASHBOARD_ID} />
        </I18nextProvider>,
      );
    });

    const switcher: HTMLElement = await screen.findByTestId(
      LANGUAGE_SWITCHER_TEST_ID,
    );
    expect(switcher).toHaveAttribute("data-language", "en");

    // Open language menu and switch to German
    await act(async () => {
      fireEvent.click(screen.getByTestId(LANGUAGE_SWITCHER_BUTTON_TEST_ID));
    });

    const germanChoice: HTMLElement = await screen.findByTestId(
      getLanguageChoiceTestId("de"),
    );
    expect(germanChoice).toHaveTextContent("Deutsch");

    await act(async () => {
      fireEvent.click(germanChoice);
    });

    await waitFor(() => {
      expect(switcher).toHaveAttribute("data-language", "de");
    });

    expect(
      window.localStorage.getItem(PUBLIC_DASHBOARD_LANGUAGE_STORAGE_KEY),
    ).toBe("de");
    await waitFor(() => {
      expect(
        screen.getByTestId(PUBLIC_FULLSCREEN_BUTTON_TEST_ID),
      ).toHaveAttribute("aria-label", german["Full Screen"]);
    });

    // The board's widgets change with it: their words came first (#22102).
    expect(i18next.t("No incidents found")).toBe(
      readDashboardLocale("de")["No incidents found"],
    );
    expect(document.documentElement.lang).toBe("de");

    await act(async () => {
      await i18next.changeLanguage("en");
    });
  });

  test("all 18 PublicDashboard locales translate the new error and toolbar strings", () => {
    const english: Record<string, string> = readLocale("en");
    const files: Array<string> = fs
      .readdirSync(LOCALES_DIR)
      .filter((file: string) => {
        return file.endsWith(".json");
      });

    expect(files).toHaveLength(18);

    const newKeys: Array<string> = [
      LOAD_FAILED_COPY.title,
      LOAD_FAILED_COPY.description,
      LOAD_FAILED_COPY.nextStep,
      "Refreshing",
      "Reset Zoom",
      "Reset to the time range before the zoom",
      "Auto-refresh settings",
      "Full Screen",
      "Exit Full Screen",
      "Untitled Dashboard",
      "Switch language",
      // The picker of a variable.
      "All",
      "All arrays",
      "All clouds",
      "All clusters",
      "All hosts",
      "All pools",
      "All vCenters",
      "Loading…",
      "No matches found",
      "No options available",
      "Search values",
      "{{count}} selected",
    ];

    for (const file of files) {
      const lang: string = file.replace(/\.json$/, "");
      const locale: Record<string, string> = readLocale(lang);

      for (const key of newKeys) {
        expect([file, key, typeof locale[key]]).toEqual([file, key, "string"]);
        expect([file, key, locale[key]!.trim().length > 0]).toEqual([
          file,
          key,
          true,
        ]);

        if (lang !== "en") {
          expect([file, key, locale[key]]).not.toEqual([
            file,
            key,
            english[key],
          ]);
        }
      }
    }
  });
});
