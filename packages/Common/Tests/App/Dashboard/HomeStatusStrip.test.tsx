// UX rule: Docs/ux/README.md#a-products-first-page
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import "@testing-library/jest-dom";
import {
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/react";
import * as fs from "fs";
import * as path from "path";
import * as React from "react";
import { MemoryRouter } from "react-router-dom";

/*
 * HOME SAYS HOW THINGS ARE ONCE (#16257).
 *
 * Home led with a red card, "6 active incidents", and right under it a row
 * of cards that said "Active incidents 6 - Needs attention": the same
 * numbers twice, with what needs attention pushed off the screen by the
 * second. It is one strip now: what the worst thing open means, in words,
 * and beside it a number for each kind, each a link to the list it counts.
 *
 * The real ProjectHealthCard with its OverviewStats, drawn from counts, in a
 * router so its links have addresses; react-i18next answers from the REAL
 * locale files.
 */

const LOCALES_DIR: string = path.join(
  __dirname,
  "../../../../App/FeatureSet/Dashboard/src/Locales",
);

type LocaleData = Record<string, unknown>;
type Language = "en" | "de" | "fa";

function readLocale(language: Language): LocaleData {
  return JSON.parse(
    fs.readFileSync(path.join(LOCALES_DIR, `${language}.json`), "utf8"),
  ) as LocaleData;
}

const LOCALES: Record<Language, LocaleData> = {
  en: readLocale("en"),
  de: readLocale("de"),
  fa: readLocale("fa"),
};

let mockLanguage: Language = "en";

function mockTranslate(key: string, options?: unknown): string {
  const words: unknown = LOCALES[mockLanguage][key];

  if (typeof words === "string") {
    return words;
  }

  if (options && typeof options === "object") {
    return (options as { defaultValue?: string }).defaultValue ?? key;
  }

  return typeof options === "string" ? options : key;
}

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return { t: mockTranslate, i18n: { language: mockLanguage } };
    },
  };
});

const PROJECT_ID: string = "65f00000000000000000cccc";

jest.mock("../../../UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: () => {
        return {
          toString: (): string => {
            return "65f00000000000000000cccc";
          },
        };
      },
    },
  };
});

import { HomeCounts } from "../../../../App/FeatureSet/Dashboard/src/Components/Home/HomeOverviewData";
import { HomeOwnerFacets } from "../../../../App/FeatureSet/Dashboard/src/Components/Home/HomeOwnerFilter";
import ProjectHealthCard, {
  ComponentProps,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Home/ProjectHealthCard";
import { STAT_TILE_KEYS } from "../../../../App/FeatureSet/Dashboard/src/Components/Home/OverviewStats";
import { getSlosAtRiskQueryParams } from "../../../../App/FeatureSet/Dashboard/src/Components/Slo/SloListFacetRoute";

const NOW: Date = new Date("2026-10-20T12:00:00.000Z");
const PROJECT_PATH: string = `/dashboard/${PROJECT_ID}`;
const EVERY_NUMBER: RegExp = /\d+/g;
// "SLO" is one in every language.
const ENGLISH_WORD: RegExp = /[a-z]{3,}/;

// A project with monitors and SLOs, and nothing open.
const QUIET: HomeCounts = {
  activeIncidents: 0,
  activeAlerts: 0,
  notOperationalMonitors: 0,
  ongoingMaintenance: 0,
  slosNeedingAttention: 0,
  totalMonitors: 12,
  totalSlos: 3,
};

// Every kind has some open, each its own number.
const BUSY: HomeCounts = {
  ...QUIET,
  activeIncidents: 6,
  activeAlerts: 4,
  notOperationalMonitors: 3,
  ongoingMaintenance: 1,
  slosNeedingAttention: 2,
};

const SRE_AND_ADA: HomeOwnerFacets = {
  selectedOwnerKeys: ["team:t-1", "user:u-1"],
  ownerOperator: "is",
};

function renderStrip(overrides: Partial<ComponentProps> = {}): void {
  render(
    <MemoryRouter initialEntries={[`${PROJECT_PATH}/home/`]}>
      <ProjectHealthCard
        counts={BUSY}
        isLoading={false}
        isRefreshing={false}
        error=""
        loadedAt={NOW}
        now={NOW}
        onRefresh={() => {}}
        {...overrides}
      />
    </MemoryRouter>,
  );
}

function strip(): HTMLElement {
  return screen.getByTestId("home-project-health");
}

function headline(): HTMLElement {
  return screen.getByRole("heading", { level: 2 });
}

function numbers(): HTMLElement {
  return screen.getByTestId("home-overview-stats");
}

function links(): Array<HTMLElement> {
  return within(numbers()).getAllByRole("link");
}

function linkOf(key: string): HTMLElement {
  return screen.getByTestId(`home-stat-${key}-tile`).closest("a")!;
}

// What a list's chips are set to by a link: its query, decoded.
function queryOf(link: HTMLElement): URLSearchParams {
  return new URLSearchParams(link.getAttribute("href")!.split("?")[1] || "");
}

function facetsIn(link: HTMLElement): Array<Record<string, unknown>> {
  return Array.from(queryOf(link))
    .filter(([name]: [string, string]): boolean => {
      return name.endsWith("-facets");
    })
    .map(([, value]: [string, string]): Record<string, unknown> => {
      return JSON.parse(value) as Record<string, unknown>;
    });
}

// Whether a link opens its list whole, whatever it remembers (#16266).
function isWholeList(link: HTMLElement): boolean {
  return queryOf(link).get("filters") === "none";
}

afterEach(() => {
  cleanup();
  mockLanguage = "en";
});

describe("the words, and beside them the numbers", () => {
  test("are one strip, in which every number is said once", () => {
    renderStrip();

    expect(headline()).toHaveTextContent("Your users are affected");
    expect(strip()).toContainElement(headline());
    expect(strip()).toContainElement(numbers());
    // 6 incidents, 4 alerts, 3 monitors, 1 maintenance event, 2 SLOs.
    expect(strip().textContent!.match(EVERY_NUMBER)).toEqual([
      "6",
      "4",
      "3",
      "1",
      "2",
    ]);
  });

  test("each number and its name are one link, to the list it counts", () => {
    renderStrip();

    expect(
      links().map((link: HTMLElement): [string, string] => {
        return [
          link.textContent!,
          link.getAttribute("href")!.split("?")[0]!.replace(PROJECT_PATH, ""),
        ];
      }),
    ).toEqual([
      ["6Active incidents", "/incidents/unresolved"],
      ["4Active alerts", "/alerts/unresolved"],
      ["3Not operational monitors", "/monitors/inoperational"],
      ["1Ongoing maintenance", "/scheduled-maintenance-events/ongoing"],
      ["2SLOs at risk", "/slos"],
    ]);

    // Read out as a number and what it counts, not run together.
    expect(
      screen.getByRole("link", { name: "6 Active incidents" }),
    ).toBeVisible();
  });

  test("a number above zero has the colour of what it counts, and a zero is grey", () => {
    renderStrip({
      counts: { ...QUIET, activeIncidents: 6, ongoingMaintenance: 1 },
    });

    expect(screen.getByTestId("home-stat-active-incidents")).toHaveClass(
      "text-red-600",
    );
    expect(screen.getByTestId("home-stat-ongoing-maintenance")).toHaveClass(
      "text-amber-700",
    );

    for (const key of [
      "active-alerts",
      "not-operational-monitors",
      "slos-needing-attention",
    ]) {
      expect(screen.getByTestId(`home-stat-${key}`)).toHaveTextContent("0");
      expect(screen.getByTestId(`home-stat-${key}`)).toHaveClass(
        "text-gray-500",
      );
    }
  });

  test("a zero says its number and its name, and no word of praise beside them", () => {
    renderStrip({ counts: QUIET });

    expect(headline()).toHaveTextContent("All systems operational");
    expect(numbers()).toHaveTextContent(
      "0Active incidents0Active alerts0Not operational monitors0Ongoing maintenance0SLOs at risk",
    );
  });

  test("what is not set up yet says so in place of its number, and opens where it is created", () => {
    renderStrip({ counts: { ...QUIET, totalMonitors: 0, totalSlos: 0 } });

    for (const [key, words, list] of [
      ["not-operational-monitors", "No monitors yet", "/monitors?filters=none"],
      ["slos-needing-attention", "No SLOs yet", "/slos"],
    ] as Array<[string, string, string]>) {
      expect(screen.queryByTestId(`home-stat-${key}`)).toBeNull();
      expect(linkOf(key)).toHaveTextContent(words);
      expect(linkOf(key)).toHaveAttribute("href", `${PROJECT_PATH}${list}`);
    }
  });

  test("a reader's own digits and words", () => {
    mockLanguage = "fa";
    renderStrip();

    expect(headline()).toHaveTextContent(
      String(LOCALES.fa["Your users are affected"]),
    );
    expect(screen.getByTestId("home-stat-active-incidents")).toHaveTextContent(
      "۶",
    );
    expect(strip().textContent).not.toMatch(ENGLISH_WORD);
  });
});

describe("the words for every state of a project", () => {
  test.each([
    [
      "an incident is open",
      { activeIncidents: 1, activeAlerts: 9 },
      "incidents",
      "Your users are affected",
      "Open an incident to see who is responding and to post updates.",
      "bg-red-50",
    ],
    [
      "alerts are open",
      { activeAlerts: 4 },
      "needs-attention",
      "Something needs attention",
      "No incident is open, but your team should take a look before users notice.",
      "bg-amber-50",
    ],
    [
      // It has no number of its own in the strip: the list under it says it.
      "a product's own work is open",
      { unresolvedExceptions: 2 },
      "needs-attention",
      "Something needs attention",
      "No incident is open, but your team should take a look before users notice.",
      "bg-amber-50",
    ],
    [
      "maintenance is in progress",
      { ongoingMaintenance: 2 },
      "maintenance",
      "Maintenance is in progress",
      "Everything else is operational, and there are no open incidents or alerts.",
      "bg-indigo-50",
    ],
    [
      "nothing is open",
      {},
      "operational",
      "All systems operational",
      "12 monitors are operational, and there are no open incidents or alerts.",
      "bg-emerald-50",
    ],
    [
      "nothing is monitored",
      { totalMonitors: 0, totalSlos: 0 },
      "not-set-up",
      "Nothing is being monitored yet",
      "Create a monitor and OneUptime will check your website, API or server around the clock, and tell you the moment something goes wrong.",
      "bg-gray-50",
    ],
  ])(
    "%s",
    (
      _name: string,
      open: Partial<HomeCounts>,
      kind: string,
      words: string,
      summary: string,
      band: string,
    ) => {
      renderStrip({ counts: { ...QUIET, ...open } });

      expect(strip()).toHaveAttribute("data-health", kind);
      expect(headline()).toHaveTextContent(words);
      expect(screen.getByTestId("home-health-summary")).toHaveTextContent(
        summary,
      );
      expect(strip().firstElementChild).toHaveClass(band);
      expect(screen.getByTestId("home-health-updated")).toHaveTextContent(
        "Updated just now",
      );
      expect(numbers()).toBeVisible();
    },
  );

  test("while it loads, the strip has its shape already: a place for the words and a cell per number, no link yet", () => {
    renderStrip({ counts: null, isLoading: true, loadedAt: null });

    expect(strip()).toHaveAttribute("data-health", "loading");
    expect(strip()).toHaveAttribute("aria-busy", "true");
    expect(screen.getByTestId("home-health-loading")).toBeInTheDocument();
    expect(numbers().children).toHaveLength(STAT_TILE_KEYS.length);
    expect(within(numbers()).queryAllByRole("link")).toEqual([]);
    // The names are known before the numbers are.
    expect(numbers()).toHaveTextContent("Active incidents");
    expect(screen.queryByRole("heading")).toBeNull();
  });

  test("a product still being read: the numbers are there, and it is not said yet that all is well", () => {
    renderStrip({ counts: QUIET, isAwaitingSignals: true });

    expect(screen.queryByRole("heading")).toBeNull();
    expect(screen.getByTestId("home-stat-active-incidents")).toHaveTextContent(
      "0",
    );

    cleanup();

    // What is open already is not waited for.
    renderStrip({ counts: BUSY, isAwaitingSignals: true });

    expect(headline()).toHaveTextContent("Your users are affected");
  });

  test("when nothing could be read, it says so and offers to try again, with no numbers at all", () => {
    let triedAgain: number = 0;
    renderStrip({
      counts: null,
      loadedAt: null,
      error: "The API is restarting.",
      onRefresh: () => {
        triedAgain++;
      },
    });

    expect(strip()).toHaveAttribute("data-health", "error");
    expect(headline()).toHaveTextContent(
      "We could not load what is happening in this project",
    );
    expect(screen.getByTestId("home-health-error")).toHaveTextContent(
      "The API is restarting.",
    );
    expect(screen.queryByTestId("home-overview-stats")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "Try again" }));

    expect(triedAgain).toBe(1);
  });

  test("a refresh that fails keeps what is on screen, and says so in place of when it was read", () => {
    renderStrip({ error: "The API is restarting." });

    expect(headline()).toHaveTextContent("Your users are affected");
    expect(screen.getByTestId("home-stat-active-incidents")).toHaveTextContent(
      "6",
    );
    expect(screen.getByTestId("home-health-refresh-failed")).toHaveTextContent(
      "Could not refresh",
    );
    expect(screen.queryByTestId("home-health-updated")).toBeNull();
  });

  test("Refresh reads it all again, and waits while it does", () => {
    let refreshed: number = 0;
    const onRefresh: () => void = (): void => {
      refreshed++;
    };
    renderStrip({ onRefresh: onRefresh });

    fireEvent.click(screen.getByRole("button", { name: "Refresh" }));
    expect(refreshed).toBe(1);

    cleanup();
    renderStrip({ onRefresh: onRefresh, isRefreshing: true });

    expect(screen.getByRole("button", { name: "Refresh" })).toBeDisabled();
    expect(headline()).toHaveTextContent("Your users are affected");
  });
});

describe("filtered by owner", () => {
  test.each([
    ["an incident is open", BUSY],
    ["an alert is open", { ...QUIET, activeAlerts: 1 }],
    ["maintenance is in progress", { ...QUIET, ongoingMaintenance: 1 }],
  ])(
    "%s: the strip says whose numbers these are",
    (_name: string, counts: HomeCounts) => {
      renderStrip({
        counts: counts,
        isFilteredByOwner: true,
        ownerFacets: SRE_AND_ADA,
      });

      expect(screen.getByTestId("home-health-owner-scope")).toHaveTextContent(
        "Counting only what matches the owner filter.",
      );
      expect(screen.queryByTestId("home-health-summary")).toBeNull();
    },
  );

  test("nothing open matches: the words say it, once, and never that all systems are operational", () => {
    renderStrip({
      counts: QUIET,
      isFilteredByOwner: true,
      ownerFacets: SRE_AND_ADA,
    });

    expect(headline()).toHaveTextContent(
      "Nothing open matches the owner filter",
    );
    expect(screen.getByTestId("home-health-summary")).toHaveTextContent(
      "Clear the filter to see the whole project.",
    );
    expect(screen.queryByTestId("home-health-owner-scope")).toBeNull();
  });

  test("every number opens its list with the same owners chosen", () => {
    renderStrip({ isFilteredByOwner: true, ownerFacets: SRE_AND_ADA });

    for (const link of links()) {
      expect(facetsIn(link)).toEqual([
        expect.objectContaining({ ...SRE_AND_ADA }),
      ]);
      expect(isWholeList(link)).toBe(false);
    }

    cleanup();
    // Not filtered, the owners given are nobody's business.
    renderStrip({ isFilteredByOwner: false, ownerFacets: SRE_AND_ADA });

    expect(
      links().map((link: HTMLElement): number => {
        return facetsIn(link).length;
      }),
    ).toEqual([0, 0, 0, 0, Object.keys(getSlosAtRiskQueryParams()).length]);
  });

  test("not filtered, each opens as many as it says, whatever its list remembers (#16266)", () => {
    renderStrip();

    // The lists of maintenance and SLOs open as they always do: they remember none.
    expect(links().map(isWholeList)).toEqual([true, true, true, false, false]);
  });

  test("what is not set up opens the whole list, where the first one is created", () => {
    renderStrip({
      counts: { ...BUSY, notOperationalMonitors: 0, totalMonitors: 0 },
      isFilteredByOwner: true,
      ownerFacets: SRE_AND_ADA,
    });

    expect(linkOf("not-operational-monitors")).toHaveAttribute(
      "href",
      `${PROJECT_PATH}/monitors?filters=none`,
    );
  });
});
