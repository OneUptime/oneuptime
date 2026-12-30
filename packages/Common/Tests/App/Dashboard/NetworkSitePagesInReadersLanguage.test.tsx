import "@testing-library/jest-dom";
import {
  afterAll,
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
import i18next from "i18next";
import React, { ReactElement } from "react";
import { initReactI18next } from "react-i18next";
import { MemoryRouter } from "react-router-dom";

/*
 * THE NETWORK MAP AND A SITE'S PAGES, DRAWN IN THE READER'S LANGUAGE (#22105).
 *
 * A site's Status Timeline put its heading together in code, "Daily Uptime -
 * Last 30 Days", so it was English in every language. The tiles above the
 * lists of sites and devices, and the line beside the map's health filter,
 * wrote their counts as plain numbers: "1234" everywhere, in Latin digits on
 * a Persian page.
 *
 * Only what the server answers is replaced, and the views that draw the map
 * itself.
 */

function mockView(testId: string): () => unknown {
  return () => {
    return {
      __esModule: true,
      default: (): ReactElement => {
        return <div data-testid={testId} />;
      },
    };
  };
}

jest.mock("../../../UI/Components/ModelTable/ModelTable", () => {
  return mockView("model-table")();
});

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/NetworkSite/SiteGeoMap",
  () => {
    return mockView("geo-map")();
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Topology/NetworkTopologyExplorer",
  () => {
    return mockView("topology-explorer")();
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Topology/NetworkTopologyLiveView",
  () => {
    return mockView("topology-live-view")();
  },
);

import DeviceSummaryCards from "../../../../App/FeatureSet/Dashboard/src/Components/NetworkDevice/DeviceSummaryCards";
import SiteSummaryCards from "../../../../App/FeatureSet/Dashboard/src/Components/NetworkSite/SiteSummaryCards";
import NetworkSiteMap from "../../../../App/FeatureSet/Dashboard/src/Pages/NetworkSite/NetworkMap";
import NetworkSiteStatusTimelinePage from "../../../../App/FeatureSet/Dashboard/src/Pages/NetworkSite/View/StatusTimeline";
import PageComponentProps from "../../../../App/FeatureSet/Dashboard/src/Pages/PageComponentProps";
import MonitorStatus from "../../../Models/DatabaseModels/MonitorStatus";
import NetworkSiteStatusTimeline from "../../../Models/DatabaseModels/NetworkSiteStatusTimeline";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import { setDateDisplayLanguage } from "../../../Types/DateLanguage";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import { followLanguageForDates } from "../../../UI/Utils/DateDisplayLanguage";
import API from "../../../UI/Utils/API/API";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import Navigation from "../../../UI/Utils/Navigation";
import ProjectUtil from "../../../UI/Utils/Project";
import { readDashboardLocale } from "../../Helpers/DashboardLocales";
import {
  forgetStatusTimelineView,
  showStatusTimelinesAsTable,
} from "../../Helpers/StatusTimelineViewChoice";

const LANGUAGES: ReadonlyArray<string> = ["en", "de", "it", "fa"];
const SITE_ID: ObjectID = new ObjectID("55555555-5555-4555-8555-555555555555");
const PAGE_PROPS: PageComponentProps = {} as PageComponentProps;

// What the server answers, by the end of the address it is asked at.
const ANSWERS: Record<string, JSONObject> = {
  "/network-site/summary": {
    totalSites: 1234,
    unhealthySites: 56,
    sitesWithNoData: 0,
    devicesWithoutSite: 7890,
    // The statuses behind the 56, which that tile's click filters by.
    unhealthyStatusIds: ["77777777-7777-4777-8777-000000000002"],
  },
  "/network-device/summary": {
    devicesUp: 12345,
    devicesDown: 67,
    devicesPending: 0,
    interfacesDown: 8901,
    totalDevices: 12412,
    devicesWithoutSite: 0,
  },
};

async function inLanguage(language: string): Promise<void> {
  await act(async () => {
    await i18next.changeLanguage(language);
  });
}

async function draw(element: ReactElement): Promise<void> {
  render(<MemoryRouter>{element}</MemoryRouter>);

  for (let i: number = 0; i < 8; i++) {
    await act(async () => {
      await Promise.resolve();
    });
  }
}

// Operational since ten days ago: enough history to measure.
function history(): NetworkSiteStatusTimeline {
  const status: MonitorStatus = new MonitorStatus();
  status._id = "77777777-7777-4777-8777-000000000001";
  status.priority = 1;
  status.isOperationalState = true;

  const row: NetworkSiteStatusTimeline = new NetworkSiteStatusTimeline();
  row.startsAt = new Date(Date.now() - 10 * 24 * 60 * 60 * 1000);
  row.monitorStatus = status;
  return row;
}

// `count` stores under one region, the first `offline` of them offline.
function level(count: number, offline: number): JSONObject {
  return {
    breadcrumb: [],
    links: [],
    children: Array.from({ length: count }, (_value: unknown, i: number) => {
      const isOffline: boolean = i < offline;

      return {
        id: `50000000-0000-4000-8000-${String(i).padStart(12, "0")}`,
        name: `Store ${String.fromCharCode(65 + (i % 26))}`,
        siteType: "Store",
        isUnitLevel: true,
        childSiteCount: 0,
        deviceCount: 1,
        currentMonitorStatus: {
          id: isOffline ? "status-offline" : "status-operational",
          name: isOffline ? "Offline" : "Operational",
          color: isOffline ? "#ff5c5c" : "#2ab57d",
          priority: isOffline ? 3 : 1,
          isOperationalState: !isOffline,
        },
      };
    }),
  };
}

beforeAll(async () => {
  const resources: Record<string, { translation: Record<string, string> }> = {};

  for (const language of LANGUAGES) {
    resources[language] = { translation: readDashboardLocale(language) };
  }

  await i18next.use(initReactI18next).init({
    lng: "en",
    fallbackLng: "en",
    resources: resources,
    interpolation: { escapeValue: false },
    keySeparator: false,
    nsSeparator: false,
  });
  followLanguageForDates(i18next);
});

beforeEach(() => {
  ANSWERS["/network-site/children"] = level(120, 5);
  ANSWERS["/network-site/map"] = { sites: [], links: [] };

  jest.spyOn(API, "post").mockImplementation((async (options: {
    url: unknown;
  }) => {
    const asked: string | undefined = Object.keys(ANSWERS).find(
      (address: string): boolean => {
        return String(options.url).endsWith(address);
      },
    );

    return new HTTPResponse<JSONObject>(
      200,
      asked ? ANSWERS[asked]! : { maintenanceWindows: [] },
      {},
    );
  }) as never);
  jest
    .spyOn(ModelAPI, "getList")
    .mockResolvedValue({ data: [history()], count: 1 } as never);
  jest.spyOn(Navigation, "getLastParamAsObjectID").mockReturnValue(SITE_ID);
  jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(SITE_ID);
  showStatusTimelinesAsTable();
});

afterEach(async () => {
  cleanup();
  jest.restoreAllMocks();
  forgetStatusTimelineView();
  window.history.replaceState(null, "", "/");
  await inLanguage("en");
});

afterAll(async () => {
  await i18next.changeLanguage("en");
  setDateDisplayLanguage("en");
});

describe("the heading over a site's thirty days", () => {
  test.each([
    ["en", "Daily Uptime — Last 30 Days"],
    ["de", "Tägliche Verfügbarkeit — letzte 30 Tage"],
    ["it", "Tempo di attività giornaliero — ultimi 30 giorni"],
    ["fa", "زمان کارکرد روزانه — ۳۰ روز گذشته"],
  ])(
    "%s reads %s, and so does its (i)",
    async (language: string, heading: string) => {
      await inLanguage(language);
      await draw(<NetworkSiteStatusTimelinePage {...PAGE_PROPS} />);

      // The page holds a number to the word after it with a no-break space.
      const said: (text: string | null) => string = (
        text: string | null,
      ): string => {
        return (text || "").replace(/\u00A0/g, " ");
      };
      const strip: HTMLElement = screen.getByTestId("site-daily-uptime-strip");

      expect(said(strip.parentElement!.textContent)).toContain(heading);
      expect(
        screen.getAllByRole("button").filter((button: HTMLElement): boolean => {
          return said(button.getAttribute("aria-label")).includes(heading);
        }),
      ).toHaveLength(1);
    },
  );
});

describe("the tiles above a list", () => {
  /*
   * Each strip with the counts of its server's answer above, the zeros
   * aside.
   */
  const STRIPS: Array<[string, ReactElement, Array<number>]> = [
    [
      "sites",
      <SiteSummaryCards
        key="sites"
        facetSelections={{}}
        facetOperators={{}}
        onTileClick={(): void => {
          // The page moves the list's chips; nothing listens here.
        }}
      />,
      [1234, 56, 7890],
    ],
    [
      "devices",
      <DeviceSummaryCards
        key="devices"
        facetSelections={{}}
        facetOperators={{}}
        onTileClick={(): void => {
          // As above.
        }}
      />,
      [12345, 67, 8901],
    ],
  ];

  const AS_WRITTEN: Record<string, string> = {
    en: "en-US",
    de: "de-DE",
    fa: "fa-IR",
  };

  for (const [name, strip, counts] of STRIPS) {
    test.each(Object.keys(AS_WRITTEN))(
      `of ${name} count as %s writes a number, for the eye and for a screen reader`,
      async (language: string) => {
        await inLanguage(language);
        await draw(strip);

        const tiles: Array<HTMLElement> = screen.getAllByRole("button", {
          name: /: /,
        });

        for (const count of counts) {
          const figure: string = new Intl.NumberFormat(
            AS_WRITTEN[language],
          ).format(count);

          expect(screen.getAllByText(figure).length).toBeGreaterThan(0);
          expect(
            tiles.filter((tile: HTMLElement): boolean => {
              return (tile.getAttribute("aria-label") || "").includes(
                `: ${figure}`,
              );
            }),
          ).toHaveLength(1);
        }
      },
    );
  }
});

describe("the line beside the map's health filter", () => {
  test.each([
    ["en", ["Showing 5 of 120:"]],
    ["de", ["5 von 120"]],
    ["fa", ["۵", "۱۲۰"]],
  ])(
    "%s says how many of how many: %s",
    async (language: string, expected: Array<string>) => {
      await inLanguage(language);
      window.history.replaceState(null, "", "/dashboard/x/network-sites/map");
      await draw(<NetworkSiteMap {...PAGE_PROPS} />);

      fireEvent.click(
        screen.getByTestId("network-map-health-filter-attention"),
      );

      const line: string =
        screen.getByTestId("network-map-health-filter-hint").textContent || "";

      for (const said of expected) {
        expect(line).toContain(said);
      }

      if (language === "fa") {
        // Not one letter or digit of the English line.
        expect(line).not.toMatch(/[0-9A-Za-z]/);
      }
    },
  );
});
