import "@testing-library/jest-dom";
import {
  afterAll,
  afterEach,
  beforeAll,
  describe,
  expect,
  test,
} from "@jest/globals";
import { act, cleanup, render, screen, within } from "@testing-library/react";
import i18next from "i18next";
import React from "react";
import { initReactI18next } from "react-i18next";
import SiteCard from "../../../../App/FeatureSet/Dashboard/src/Components/NetworkSite/SiteCard";
import StatusChipGroup, {
  StatusChipOption,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Filters/StatusChipGroup";
import { buildSiteHealthFilterOptions } from "../../../../App/FeatureSet/Dashboard/src/Components/NetworkSite/SiteHealthFilter";
import {
  SiteChildView,
  SiteMapMode,
  SiteStatusInfo,
  SiteUnitStats,
} from "../../../../App/FeatureSet/Dashboard/src/Components/NetworkSite/SiteHierarchyTypes";
import {
  describeMapCoverage,
  GENERIC_SITE_TYPE_LABEL,
} from "../../../../App/FeatureSet/Dashboard/src/Components/NetworkSite/SiteMapViewModel";
import {
  DeviceHealthCounts,
  emptyDeviceHealthCounts,
} from "../../../Utils/NetworkDevice/DeviceHealthStateUtil";
import { setDateDisplayLanguage } from "../../../Types/DateLanguage";
import { followLanguageForDates } from "../../../UI/Utils/DateDisplayLanguage";
import { readDashboardLocale } from "../../Helpers/DashboardLocales";

/*
 * THE CARDS UNDER THE NETWORK MAP SAY HOW A SITE IS (#22003).
 *
 * A card counted every unit that is not operational as down, so a region
 * where two stores had not been checked yet read "2 of 6 units down" in
 * amber while nothing was wrong there. A card now counts what is offline,
 * degraded and without a status apart, in the words of the map's legend, and
 * only what is wrong is colored.
 */

const LANGUAGES: ReadonlyArray<string> = ["en", "de", "fa"];

const OPERATIONAL: SiteStatusInfo = {
  id: "status-operational",
  priority: 1,
  name: "Operational",
  color: "#2ab57d",
  isOperationalState: true,
};

const OFFLINE: SiteStatusInfo = {
  id: "status-offline",
  priority: 3,
  name: "Offline",
  color: "#ff5c5c",
  isOperationalState: false,
};

interface CardInput {
  dailyUptimePercent?: number;
  isUnitLevel?: boolean;
  status?: SiteStatusInfo | undefined;
  units?: SiteUnitStats;
  devices?: Partial<DeviceHealthCounts>;
}

function units(
  totalUnits: number,
  operationalUnits: number,
  degradedUnits: number,
  offlineUnits: number,
): SiteUnitStats {
  return { totalUnits, operationalUnits, degradedUnits, offlineUnits };
}

function site(input: CardInput): SiteChildView {
  const deviceStats: DeviceHealthCounts = {
    ...emptyDeviceHealthCounts(),
    ...input.devices,
  };

  return {
    id: "site-1",
    name: "Great Lakes",
    siteType: input.isUnitLevel ? "Store" : "Region",
    isUnitLevel: input.isUnitLevel === true,
    currentMonitorStatus: input.status,
    childSiteCount: input.isUnitLevel ? 0 : 12,
    deviceCount: deviceStats.total,
    deviceStats: deviceStats,
    monitorStats: emptyDeviceHealthCounts(),
    unitStats: input.units || units(0, 0, 0, 0),
    uptimePercent: 99.5,
    dailyUptimePercent: input.dailyUptimePercent ?? null,
    isUnderMaintenance: false,
  };
}

function card(input: CardInput): HTMLElement {
  render(<SiteCard site={site(input)} />);
  return screen.getByTestId("site-card-site-1");
}

function otherUnits(cardElement: HTMLElement): string | null {
  const line: HTMLElement | null = within(cardElement).queryByTestId(
    "site-card-other-units-site-1",
  );
  return line ? line.textContent : null;
}

async function inLanguage(language: string): Promise<void> {
  await act(async () => {
    await i18next.changeLanguage(language);
  });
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

afterEach(async () => {
  cleanup();
  await inLanguage("en");
});

afterAll(async () => {
  await i18next.changeLanguage("en");
  setDateDisplayLanguage("en");
});

describe("a region's card", () => {
  test("counts units with no status yet apart from what is up, and colors nothing for them", () => {
    const cardElement: HTMLElement = card({
      status: OPERATIONAL,
      units: units(6, 4, 0, 0),
    });

    expect(within(cardElement).getByText("4")).toHaveClass("text-emerald-600");
    expect(
      within(cardElement).getByText("units operational"),
    ).toBeInTheDocument();
    expect(otherUnits(cardElement)).toBe("2 with no status yet");
    expect(within(cardElement).queryByRole("img")).not.toBeInTheDocument();
  });

  test("leads with what is offline, and says what else there is", () => {
    const cardElement: HTMLElement = card({
      status: OFFLINE,
      units: units(12, 8, 1, 1),
    });

    // One of ten that have a status: the region is degraded, not dark.
    expect(within(cardElement).getByText("1")).toHaveClass("text-amber-600");
    expect(
      within(cardElement).getByText("of 12 units offline"),
    ).toBeInTheDocument();
    expect(otherUnits(cardElement)).toBe("1 degraded · 2 with no status yet");
    expect(
      within(cardElement).getByRole("img", {
        name: "8 of 12 units operational",
      }),
    ).toBeInTheDocument();
  });

  test("turns red once half of the units that have a status are offline", () => {
    const cardElement: HTMLElement = card({
      status: OFFLINE,
      units: units(6, 1, 0, 1),
    });

    expect(
      within(cardElement).getByText("of 6 units offline").previousSibling,
    ).toHaveClass("text-red-600");
    expect(otherUnits(cardElement)).toBe("4 with no status yet");
  });

  test("is gray when none of its units has a status, and calls it that", () => {
    const cardElement: HTMLElement = card({
      units: units(3, 0, 0, 0),
    });

    expect(within(cardElement).getByText("3")).toHaveClass("text-gray-500");
    expect(
      within(cardElement).getByText("units with no status yet"),
    ).toBeInTheDocument();
    expect(within(cardElement).getByText("No status yet")).toBeInTheDocument();
    expect(otherUnits(cardElement)).toBeNull();
  });

  test("never cuts off what its count says", () => {
    const cardElement: HTMLElement = card({
      status: OFFLINE,
      units: units(12, 8, 1, 1),
    });

    expect(
      within(cardElement).getByText("of 12 units offline"),
    ).not.toHaveClass("truncate");
  });
});

describe("a unit's own card", () => {
  test("leaves its status to say how it is: no count of the one unit it is", () => {
    const cardElement: HTMLElement = card({
      isUnitLevel: true,
      status: OFFLINE,
      units: units(1, 0, 0, 1),
      devices: { total: 3, down: 3 },
    });

    expect(within(cardElement).getByText("Offline")).toBeInTheDocument();
    expect(cardElement.textContent).not.toContain("unit");
    expect(within(cardElement).queryByRole("img")).not.toBeInTheDocument();
  });
});

describe("the devices on a card", () => {
  test("are red when one is down", () => {
    const cardElement: HTMLElement = card({
      status: OFFLINE,
      devices: { total: 9, down: 2, degraded: 1 },
    });

    expect(
      within(cardElement).getByText("2 down, 1 degraded of 9 devices"),
    ).toHaveClass("text-red-600");
  });

  test("are amber when the worst of them is degraded", () => {
    const cardElement: HTMLElement = card({
      status: OPERATIONAL,
      devices: { total: 9, degraded: 1 },
    });

    expect(
      within(cardElement).getByText("1 degraded of 9 devices"),
    ).toHaveClass("text-amber-700");
  });
});

describe("in the reader's language", () => {
  test("German says every line of a card in German", async () => {
    await inLanguage("de");
    const cardElement: HTMLElement = card({
      units: units(12, 8, 1, 1),
      devices: { total: 36, down: 3, degraded: 1 },
    });

    expect(cardElement).toHaveTextContent("Noch kein Status");
    expect(cardElement).toHaveTextContent("von 12 Einheiten offline");
    expect(cardElement).toHaveTextContent(
      "3 von 36 Geräten ausgefallen, 1 beeinträchtigt",
    );
  });

  // The uptime was the one figure of a card in English (#22106).
  test.each([
    ["en", "99.5%", "98.8%"],
    ["de", "99,5\u00A0%", "98,8\u00A0%"],
    ["fa", "۹۹٫۵٪", "۹۸٫۸٪"],
  ])(
    "%s writes a card's uptime as its readers do: %s, and today %s",
    async (language: string, month: string, day: string) => {
      await inLanguage(language);
      const cardElement: HTMLElement = card({
        units: units(12, 8, 1, 1),
        devices: { total: 36, down: 3, degraded: 1 },
        dailyUptimePercent: 98.76,
      });

      expect(cardElement.textContent).toContain(month);
      expect(cardElement.textContent).toContain(day);

      if (language === "fa") {
        // And every other figure of the card.
        expect(cardElement.textContent).not.toMatch(/[0-9]/);
      }
    },
  );

  /*
   * "site" is OneUptime's own word where a level mixes site types. Put into
   * the sentence as a type is, it read "6 sites auf der Karte".
   */
  test.each([
    ["de", 6, 6, "6 Standorte auf der Karte"],
    ["de", 1, 1, "1 Standort auf der Karte"],
    ["de", 2, 6, "2 von 6 Standorten im Blick"],
    ["fa", 6, 6, "۶ سایت روی نقشه"],
  ])(
    "%s counts a level of mixed types in its own words: %i of %i",
    async (
      language: string,
      inViewCount: number,
      markerCount: number,
      expected: string,
    ) => {
      await inLanguage(language);
      expect(
        describeMapCoverage({
          mode: "grouped",
          markerCount: markerCount,
          inViewCount: inViewCount,
          siteCount: markerCount,
          childTypeLabel: GENERIC_SITE_TYPE_LABEL,
        }),
      ).toBe(expected);
    },
  );

  // "1 region" and "2 of 3 regions" were in Latin digits under a Persian map (#22106).
  test.each<[SiteMapMode, string, number, number, string]>([
    ["grouped", "Region", 1, 1, "۱"],
    ["grouped", "Region", 2, 3, "۳"],
    ["grouped", GENERIC_SITE_TYPE_LABEL, 2, 6, "۶"],
    ["all", GENERIC_SITE_TYPE_LABEL, 5, 12, "۱۲"],
  ])(
    "Persian counts what is on the map in its own digits: %s, %s, %i of %i",
    async (
      mode: SiteMapMode,
      childTypeLabel: string,
      inViewCount: number,
      count: number,
      expected: string,
    ) => {
      await inLanguage("fa");
      const line: string = describeMapCoverage({
        mode: mode,
        markerCount: count,
        inViewCount: inViewCount,
        siteCount: count,
        childTypeLabel: childTypeLabel,
      });

      expect(line).toContain(expected);
      expect(line).not.toMatch(/[0-9]/);
    },
  );

  test("the filter's counts are in the reader's digits, and its help in their words", async () => {
    await inLanguage("fa");
    const options: Array<StatusChipOption> = buildSiteHealthFilterOptions(
      { total: 12, attention: 3, operational: 7, unknown: 2 },
      "site",
    );
    render(
      <StatusChipGroup
        ariaLabel="Filter by site health"
        options={options}
        value="all"
        onChange={(): void => {
          // Nothing listens here.
        }}
      />,
    );

    const all: HTMLElement = screen.getByTestId(
      "network-map-health-filter-all",
    );
    const attention: HTMLElement = screen.getByTestId(
      "network-map-health-filter-attention",
    );
    expect(all).toHaveTextContent("۱۲");
    expect(attention).toHaveTextContent("۳");
    for (const chip of [all, attention]) {
      expect(chip.title).toBeTruthy();
      expect(chip.title).not.toMatch(/[a-z]/i);
    }
  });
});
