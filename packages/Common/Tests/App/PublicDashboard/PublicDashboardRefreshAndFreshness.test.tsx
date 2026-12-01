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
  waitFor,
  within,
} from "@testing-library/react";
import fs from "fs";
import { createInstance, i18n } from "i18next";
import path from "path";
import React, { ReactElement } from "react";
import { I18nextProvider, initReactI18next } from "react-i18next";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import DashboardComponentType from "../../../Types/Dashboard/DashboardComponentType";
import DashboardViewConfig, {
  AutoRefreshInterval,
} from "../../../Types/Dashboard/DashboardViewConfig";
import { JSONObject, ObjectType } from "../../../Types/JSON";
import JSONFunctions from "../../../Types/JSONFunctions";
import ObjectID from "../../../Types/ObjectID";
import getJestMockFunction, { MockFunction } from "../../MockType";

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
      default: (props: { refreshTick?: number }): ReactElement => {
        return (
          <div
            data-testid="mock-dashboard-canvas"
            data-refresh-tick={String(props.refreshTick ?? 0)}
          />
        );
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

jest.mock("../../../UI/Components/Date/RangeStartAndEndDateView", () => {
  return {
    __esModule: true,
    default: (): ReactElement => {
      return <div data-testid="mock-time-range-picker">Past 1 hour</div>;
    },
  };
});

import DashboardViewPage from "../../../../App/FeatureSet/PublicDashboard/src/Pages/DashboardView/DashboardViewPage";
import {
  PUBLIC_AUTO_REFRESH_MENU_TEST_ID,
  PUBLIC_LAST_UPDATED_TEST_ID,
  PUBLIC_REFRESH_BUTTON_TEST_ID,
} from "../../../../App/FeatureSet/PublicDashboard/src/Pages/DashboardView/DashboardToolbarCopy";

const DASHBOARD_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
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
    },
    keySeparator: false,
    nsSeparator: false,
    interpolation: { escapeValue: false },
  });

  return instance;
};

const buildDashboardResponse: (
  refreshInterval?: AutoRefreshInterval,
) => HTTPResponse<JSONObject> = (
  refreshInterval?: AutoRefreshInterval,
): HTTPResponse<JSONObject> => {
  const config: DashboardViewConfig = {
    _type: ObjectType.DashboardViewConfig,
    heightInDashboardUnits: 6,
    refreshInterval: refreshInterval,
    components: [
      {
        _type: ObjectType.DashboardComponent,
        componentId: ObjectID.generate(),
        componentType: DashboardComponentType.Text,
        topInDashboardUnits: 0,
        leftInDashboardUnits: 0,
        widthInDashboardUnits: 6,
        heightInDashboardUnits: 3,
        minWidthInDashboardUnits: 1,
        minHeightInDashboardUnits: 1,
        arguments: {
          text: "Healthy",
          isBold: false,
          isItalic: false,
          isUnderline: false,
        },
      },
    ],
  } as unknown as DashboardViewConfig;

  return new HTTPResponse<JSONObject>(
    200,
    {
      name: "Production API",
      pageTitle: "Production API",
      dashboardViewConfig: JSONFunctions.serialize(
        config as unknown as JSONObject,
      ),
    },
    {},
  );
};

beforeEach(() => {
  apiPostMock.mockReset();
  window.localStorage.clear();
  window.history.replaceState(null, "", "/public-dashboard/board");
});

afterEach(() => {
  cleanup();
  window.localStorage.clear();
  window.history.replaceState(null, "", "/");
  jest.restoreAllMocks();
});

describe("Public Dashboard manual Refresh, freshness indicator, and localized auto-refresh", () => {
  test("shows Last updated after load and manual Refresh increments canvas refreshTick even when auto-refresh is Off", async () => {
    apiPostMock.mockResolvedValue(buildDashboardResponse());

    const i18nInstance: i18n = await createI18nForTest("en");

    await act(async () => {
      render(
        <I18nextProvider i18n={i18nInstance}>
          <DashboardViewPage dashboardId={DASHBOARD_ID} />
        </I18nextProvider>,
      );
    });

    const canvas: HTMLElement = await screen.findByTestId(
      "mock-dashboard-canvas",
    );
    expect(canvas).toHaveAttribute("data-refresh-tick", "0");

    const lastUpdated: HTMLElement = screen.getByTestId(
      PUBLIC_LAST_UPDATED_TEST_ID,
    );
    expect(lastUpdated.textContent || "").toMatch(/^Updated \S+/);

    const refreshButton: HTMLElement = screen.getByTestId(
      PUBLIC_REFRESH_BUTTON_TEST_ID,
    );
    expect(refreshButton).toHaveAttribute("aria-label", "Refresh");

    await act(async () => {
      fireEvent.click(refreshButton);
    });

    expect(canvas).toHaveAttribute("data-refresh-tick", "1");
    expect(screen.getByText("Refreshing")).toBeInTheDocument();

    await waitFor(() => {
      expect(screen.queryByText("Refreshing")).toBeNull();
    });
  });

  test("localizes Refresh, Updated timestamp, and auto-refresh interval labels in German", async () => {
    apiPostMock.mockResolvedValue(
      buildDashboardResponse(AutoRefreshInterval.ONE_MINUTE),
    );

    const i18nInstance: i18n = await createI18nForTest("de");
    const german: Record<string, string> = readLocale("de");

    await act(async () => {
      render(
        <I18nextProvider i18n={i18nInstance}>
          <DashboardViewPage dashboardId={DASHBOARD_ID} />
        </I18nextProvider>,
      );
    });

    const refreshButton: HTMLElement = await screen.findByTestId(
      PUBLIC_REFRESH_BUTTON_TEST_ID,
    );
    expect(refreshButton).toHaveAttribute("aria-label", german["Refresh"]);

    const lastUpdated: HTMLElement = screen.getByTestId(
      PUBLIC_LAST_UPDATED_TEST_ID,
    );
    expect(lastUpdated.textContent || "").toContain("Aktualisiert");

    const autoRefreshButton: HTMLElement = screen.getByTestId(
      PUBLIC_AUTO_REFRESH_MENU_TEST_ID,
    );
    expect((autoRefreshButton.textContent || "").trim()).toBe("1\u00A0Min.");

    await act(async () => {
      fireEvent.click(autoRefreshButton);
    });

    const menu: HTMLElement = screen.getByRole("menu");
    const labels: Array<string> = within(menu)
      .getAllByRole("menuitemradio")
      .map((item: HTMLElement): string => {
        return (item.textContent || "").trim();
      });

    expect(labels[0]).toBe("Standard (1\u00A0Min.)");
    expect(labels[1]).toBe(german["Off"]);
    expect(labels).toContain("30\u00A0Sek.");
    expect(labels).toContain("5\u00A0Min.");
  });

  test("all 18 PublicDashboard locales translate the new refresh and auto-refresh keys", () => {
    const english: Record<string, string> = readLocale("en");
    const files: Array<string> = fs
      .readdirSync(LOCALES_DIR)
      .filter((file: string): boolean => {
        return file.endsWith(".json");
      });

    expect(files).toHaveLength(18);

    const keys: Array<string> = [
      "Refresh",
      "Refresh now",
      "Updated {{time}}",
      "Off",
      "Default ({{value}})",
    ];

    for (const file of files) {
      const lang: string = file.replace(/\.json$/, "");
      const locale: Record<string, string> = readLocale(lang);

      for (const key of keys) {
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
