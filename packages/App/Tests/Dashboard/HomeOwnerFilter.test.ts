// UX rule: Docs/ux/README.md#a-products-first-page
import { beforeAll, beforeEach, describe, expect, test } from "@jest/globals";
import * as fs from "fs";
import * as path from "path";
import { seededRandom, SeededRandom } from "Common/Tests/Helpers/SeededRandom";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONObject } from "Common/Types/JSON";
import OwnedBy, {
  OWNED_BY_QUERY_KEY,
  OwnedByMatch,
} from "Common/Types/BaseDatabase/OwnedBy";
import SloStatus from "Common/Types/ServiceLevelObjective/SloStatus";
import {
  createTranslator,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";
import { HomeCounts } from "../../FeatureSet/Dashboard/src/Components/Home/HomeOverviewData";
import {
  getProjectHealth,
  OWNERS_CLEAR_HEADLINE,
  OWNERS_CLEAR_SUMMARY,
  OWNERS_SCOPE_NOTE,
  ProjectHealth,
  ProjectHealthKind,
  ProjectHealthText,
  ProjectHealthTone,
  translateProjectHealthText,
} from "../../FeatureSet/Dashboard/src/Components/Home/ProjectHealth";
import {
  FacetSelectionState,
  parseFacetSelectionState,
  sanitizeFacetSelectionState,
} from "../../FeatureSet/Dashboard/src/Components/ResourceOwners/FacetSelectionState";
import { FilterOperator } from "../../FeatureSet/Dashboard/src/Components/ResourceOwners/FilterChipDropdownTypes";
import { buildOwnerFacetQuery } from "../../FeatureSet/Dashboard/src/Components/ResourceOwners/OwnerFacetQuery";
import {
  SLO_ENABLED_FACET_KEY,
  SLO_LIST_FACETS,
  SLO_STATUS_FACET_KEY,
  SLOS_TABLE_ID,
  SloEnabledFacetValue,
} from "../../FeatureSet/Dashboard/src/Components/Slo/SloStatusSummaryTiles";
import {
  ALERTS_LIST_URL_STATE_KEY,
  ALL_SCHEDULED_MAINTENANCE_EVENTS_LIST_URL_STATE_KEY,
  INCIDENTS_LIST_URL_STATE_KEY,
  MONITORS_LIST_URL_STATE_KEY,
  SCHEDULED_MAINTENANCE_LIST_URL_STATE_KEY,
} from "../../FeatureSet/Dashboard/src/Utils/ListUrlStateKeys";

/*
 * HOME, FILTERED BY OWNER (#12701), without a browser.
 *
 * The verdict Home leads with, when its counts are what the Owner chip
 * matches: what is open among them decides it as it does for the project,
 * and nothing open says so in words of its own - never "All systems
 * operational", which would speak for every other team too, and never
 * "Nothing is being monitored yet" with its button to create a monitor.
 *
 * And the lists Home's numbers, its View all links and Upcoming
 * maintenance open: each opens with its own Owner chip set to the people
 * and teams Home was filtered by, matched the same way, so the list shows
 * what Home counted. These drive the real Navigation, RouteMap and
 * TableFilterUrlState against a stubbed browser, as SloListFacetRoute.test.ts
 * does, and read the chips back as the list's hook does on mount.
 */

function counts(overrides: Partial<HomeCounts> = {}): HomeCounts {
  return {
    activeIncidents: 0,
    activeAlerts: 0,
    notOperationalMonitors: 0,
    ongoingMaintenance: 0,
    slosNeedingAttention: 0,
    totalMonitors: 0,
    totalSlos: 0,
    ...overrides,
  };
}

// English, as the dashboard reads it with no locale loaded.
const ENGLISH: Translator = createTranslator(undefined, "en");

function words(value: ProjectHealthText): string {
  return translateProjectHealthText(ENGLISH, value);
}

describe("the verdict, filtered by owner", () => {
  test("nothing open among what the filter matches is said in its own words", () => {
    const health: ProjectHealth = getProjectHealth(
      counts({ totalMonitors: 12, totalSlos: 3, activeProductsCount: 4 }),
      { isFilteredByOwner: true },
    );

    expect(health.kind).toBe(ProjectHealthKind.OwnersClear);
    expect(health.tone).toBe(ProjectHealthTone.Success);
    expect(health.icon).toBe(IconProp.CheckCircle);
    expect(words(health.headline)).toBe(
      "Nothing open matches the owner filter",
    );
    expect(words(health.summary)).toBe(
      "Clear the filter to see the whole project.",
    );
  });

  test("never All systems operational, which would speak for the whole project", () => {
    const health: ProjectHealth = getProjectHealth(
      counts({ totalMonitors: 40 }),
      { isFilteredByOwner: true },
    );

    expect(health.kind).not.toBe(ProjectHealthKind.Operational);
    expect(words(health.headline)).not.toBe("All systems operational");
  });

  test("never Nothing is being monitored yet: a filter is not answered with a setup", () => {
    const health: ProjectHealth = getProjectHealth(counts(), {
      isFilteredByOwner: true,
    });

    expect(health.kind).toBe(ProjectHealthKind.OwnersClear);
    expect(health.kind).not.toBe(ProjectHealthKind.NotSetUp);
    expect(words(health.headline)).not.toBe("Nothing is being monitored yet");
  });

  test.each([
    [
      "an open incident",
      counts({ activeIncidents: 2, activeAlerts: 1 }),
      ProjectHealthKind.Incidents,
      "Your users are affected",
    ],
    [
      "an open alert",
      counts({ activeAlerts: 1 }),
      ProjectHealthKind.NeedsAttention,
      "Something needs attention",
    ],
    [
      "a monitor that is down",
      counts({ notOperationalMonitors: 3, totalMonitors: 3 }),
      ProjectHealthKind.NeedsAttention,
      "Something needs attention",
    ],
    [
      "an SLO at risk",
      counts({ slosNeedingAttention: 1, totalSlos: 1 }),
      ProjectHealthKind.NeedsAttention,
      "Something needs attention",
    ],
    [
      "maintenance in progress",
      counts({ ongoingMaintenance: 1 }),
      ProjectHealthKind.Maintenance,
      "Maintenance is in progress",
    ],
  ] as Array<[string, HomeCounts, ProjectHealthKind, string]>)(
    "%s decides it as it does for the whole project",
    (
      _case: string,
      sample: HomeCounts,
      kind: ProjectHealthKind,
      headline: string,
    ) => {
      const filtered: ProjectHealth = getProjectHealth(sample, {
        isFilteredByOwner: true,
      });

      expect(filtered).toEqual(getProjectHealth(sample));
      expect(filtered.kind).toBe(kind);
      expect(words(filtered.headline)).toBe(headline);
    },
  );

  test("over any counts: the same verdict as unfiltered while something is open, its own otherwise", () => {
    const random: SeededRandom = seededRandom(12701);

    for (let draw: number = 0; draw < 2000; draw++) {
      const sample: HomeCounts = counts({
        activeIncidents: random(4) === 0 ? random(3) : 0,
        activeAlerts: random(4) === 0 ? random(4) : 0,
        notOperationalMonitors: random(4) === 0 ? random(4) : 0,
        slosNeedingAttention: random(4) === 0 ? random(3) : 0,
        ongoingMaintenance: random(4) === 0 ? random(3) : 0,
        totalMonitors: random(2) === 0 ? random(30) : 0,
        totalSlos: random(4),
        activeProductsCount: random(3),
      });

      const unfiltered: ProjectHealth = getProjectHealth(sample);
      const filtered: ProjectHealth = getProjectHealth(sample, {
        isFilteredByOwner: true,
      });
      const isAnythingOpen: boolean =
        sample.activeIncidents +
          sample.activeAlerts +
          sample.notOperationalMonitors +
          sample.slosNeedingAttention +
          sample.ongoingMaintenance >
        0;

      if (isAnythingOpen) {
        expect({ sample, filtered }).toEqual({ sample, filtered: unfiltered });
      } else {
        expect({ sample, kind: filtered.kind }).toEqual({
          sample,
          kind: ProjectHealthKind.OwnersClear,
        });
      }

      // Not filtered, the verdict is exactly what it always was.
      expect(getProjectHealth(sample, { isFilteredByOwner: false })).toEqual(
        unfiltered,
      );
      expect(getProjectHealth(sample, {})).toEqual(unfiltered);
    }
  });

  test("the words name the filter, so they hold for every way the chip matches", () => {
    /*
     * The chip matches the people and teams picked, everyone but them, what
     * has no owner and what has any: "the owners you picked" would be false
     * for three of the four.
     */
    for (const english of [
      OWNERS_CLEAR_HEADLINE,
      OWNERS_CLEAR_SUMMARY,
      OWNERS_SCOPE_NOTE,
    ]) {
      expect(english).not.toMatch(/you picked|selected|chose/);
    }

    expect(OWNERS_SCOPE_NOTE).toBe(
      "Counting only what matches the owner filter.",
    );
  });
});

// ─── The lists Home opens ──────────────────────────────────────────────────

const PROJECT_ID: string = "0193a1b2-3c4d-4e5f-8a9b-0c1d2e3f4a5b";
const HOME_PATH: string = `/dashboard/${PROJECT_ID}/home/`;

const SRE_TEAM_ID: string = "0193a1b2-3c4d-4e5f-8a9b-00000000000a";
const PAYMENTS_TEAM_ID: string = "0193a1b2-3c4d-4e5f-8a9b-00000000000b";
const ADA_ID: string = "0193a1b2-3c4d-4e5f-8a9b-00000000000c";

const browser: {
  location: { pathname: string; search: string; hash: string };
  history: { state: unknown; replaceState: () => void };
} = {
  location: { pathname: HOME_PATH, search: "", hash: "" },
  history: {
    state: null,
    replaceState: (): void => {
      // no-op; these tests never assert on replaceState.
    },
  },
};

type HomeOwnerFilterModule =
  typeof import("../../FeatureSet/Dashboard/src/Components/Home/HomeOwnerFilter");
type HomeRouteModule =
  typeof import("../../FeatureSet/Dashboard/src/Components/Home/HomeListRoute");
type SloRouteModule =
  typeof import("../../FeatureSet/Dashboard/src/Components/Slo/SloListFacetRoute");
type PageMapEnum =
  (typeof import("../../FeatureSet/Dashboard/src/Utils/PageMap"))["default"];
type RememberingListsModule =
  typeof import("../../FeatureSet/Dashboard/src/Utils/RememberingLists");
type RouteMapModule =
  typeof import("../../FeatureSet/Dashboard/src/Utils/RouteMap");
type NavigationClass = (typeof import("Common/UI/Utils/Navigation"))["default"];
type RouteClass = (typeof import("Common/Types/API/Route"))["default"];
type TableFilterUrlStateClass =
  (typeof import("Common/UI/Utils/TableFilterUrlState"))["default"];

let ownerFilterModule: HomeOwnerFilterModule;
let homeRouteModule: HomeRouteModule;
let sloRouteModule: SloRouteModule;
let PageMap: PageMapEnum;
let rememberingListsModule: RememberingListsModule;
let routeMapModule: RouteMapModule;
let Navigation: NavigationClass;
let TableFilterUrlState: TableFilterUrlStateClass;
let navigatedTo: Array<string> = [];

/*
 * Common/UI/Config reads `window` the moment it loads, and RouteMap pulls it
 * in, so the browser stub has to exist before any of them do - hence the
 * deferred imports.
 */
beforeAll(async () => {
  (globalThis as Record<string, unknown>)["window"] = browser;

  for (const storageName of ["sessionStorage", "localStorage"]) {
    Object.defineProperty(globalThis, storageName, {
      value: {
        getItem: (): null => {
          return null;
        },
        setItem: (): void => {
          // no-op
        },
        removeItem: (): void => {
          // no-op
        },
      },
      configurable: true,
      writable: true,
    });
  }

  ownerFilterModule = await import(
    "../../FeatureSet/Dashboard/src/Components/Home/HomeOwnerFilter"
  );
  homeRouteModule = await import(
    "../../FeatureSet/Dashboard/src/Components/Home/HomeListRoute"
  );
  sloRouteModule = await import(
    "../../FeatureSet/Dashboard/src/Components/Slo/SloListFacetRoute"
  );
  PageMap = (await import("../../FeatureSet/Dashboard/src/Utils/PageMap"))
    .default;
  rememberingListsModule = await import(
    "../../FeatureSet/Dashboard/src/Utils/RememberingLists"
  );
  routeMapModule = await import(
    "../../FeatureSet/Dashboard/src/Utils/RouteMap"
  );
  Navigation = (await import("Common/UI/Utils/Navigation")).default;
  TableFilterUrlState = (await import("Common/UI/Utils/TableFilterUrlState"))
    .default;
});

function standAt(pathname: string, search: string = ""): void {
  browser.location.pathname = pathname;
  browser.location.search = search;
  Navigation.setLocation({ pathname: pathname } as unknown as Parameters<
    typeof Navigation.setLocation
  >[0]);
  navigatedTo = [];
  Navigation.setNavigateHook(((to: string): void => {
    navigatedTo.push(to);
  }) as unknown as Parameters<typeof Navigation.setNavigateHook>[0]);
}

// Follow a route the way a click does, and end up standing where it went.
function follow(route: InstanceType<RouteClass>): void {
  Navigation.navigate(route);

  expect(navigatedTo).toHaveLength(1);

  const [pathname, search] = navigatedTo[0]!.split("?") as [
    string,
    string | undefined,
  ];

  standAt(pathname, search ? `?${search}` : "");
}

// Where a list of the current project lives.
function pathOf(pageMap: string): string {
  return routeMapModule.RouteUtil.populateRouteParams(
    routeMapModule.default[
      pageMap as keyof typeof routeMapModule.default
    ] as InstanceType<RouteClass>,
  ).toString();
}

// The chips a list restores from the address, as useResourceOwners does.
function chipsOn(listKey: string): FacetSelectionState {
  return sanitizeFacetSelectionState(
    parseFacetSelectionState(TableFilterUrlState.read(listKey, "facets")),
    listKey === SLOS_TABLE_ID ? SLO_LIST_FACETS : [],
  );
}

// What a list's Owner chip asks the server for, with those chips.
function ownerFilterOf(chips: FacetSelectionState): JSONObject | null {
  return (
    buildOwnerFacetQuery({
      operator: chips.ownerOperator,
      ownerKeys: chips.selectedOwnerKeys,
    })?.toJSON() || null
  );
}

// Home filtered by the SRE team and Ada, as its own Owner chip says it.
const SRE_AND_ADA: {
  selectedOwnerKeys: Array<string>;
  ownerOperator: FilterOperator;
} = {
  selectedOwnerKeys: [`team:${SRE_TEAM_ID}`, `user:${ADA_ID}`],
  ownerOperator: "is",
};

beforeEach(() => {
  standAt(HOME_PATH);
});

describe("the lists Home opens, filtered by owner", () => {
  test("are every list a number, a View all or Upcoming maintenance opens, each by the key its chips are kept under", () => {
    expect(ownerFilterModule.HOME_LIST_URL_STATE_KEYS).toEqual({
      [PageMap.UNRESOLVED_INCIDENTS]: "incidents-table",
      [PageMap.UNRESOLVED_ALERTS]: "alerts-table",
      [PageMap.MONITORS_INOPERATIONAL]: "monitors-table",
      [PageMap.ONGOING_SCHEDULED_MAINTENANCE_EVENTS]:
        "scheduled-maintenance-table",
      [PageMap.SLOS]: "slos-table",
      [PageMap.SCHEDULED_MAINTENANCE_EVENTS]:
        "all-scheduled-maintenance-events-table",
    });
  });

  test("each opens with its Owner chip set to the people and teams Home counted", () => {
    for (const [pageMap, listKey] of Object.entries(
      ownerFilterModule.HOME_LIST_URL_STATE_KEYS,
    ) as Array<[string, string]>) {
      standAt(HOME_PATH);

      follow(
        homeRouteModule.getHomeListRoute(
          pageMap as Parameters<typeof homeRouteModule.getHomeListRoute>[0],
          undefined,
          SRE_AND_ADA,
        ),
      );

      const chips: FacetSelectionState = chipsOn(listKey);

      expect({ pageMap, pathname: browser.location.pathname }).toEqual({
        pageMap,
        pathname: pathOf(pageMap),
      });
      expect({ pageMap, owners: chips.selectedOwnerKeys }).toEqual({
        pageMap,
        owners: SRE_AND_ADA.selectedOwnerKeys,
      });
      expect(chips.ownerOperator).toBe("is");
    }
  });

  test.each([
    ["is", [`team:${SRE_TEAM_ID}`], OwnedByMatch.AnyOf],
    ["is_not", [`team:${SRE_TEAM_ID}`], OwnedByMatch.NoneOf],
    ["is_empty", [], OwnedByMatch.NoOwner],
    ["is_not_empty", [], OwnedByMatch.AnyOwner],
  ] as Array<[FilterOperator, Array<string>, OwnedByMatch]>)(
    "Owner %s: the list asks for exactly what Home asked for",
    (
      operator: FilterOperator,
      selectedOwnerKeys: Array<string>,
      match: OwnedByMatch,
    ) => {
      const homeFilter: OwnedBy | null = buildOwnerFacetQuery({
        operator: operator,
        ownerKeys: selectedOwnerKeys,
      });

      expect(homeFilter?.match).toBe(match);

      for (const [pageMap, listKey] of Object.entries(
        ownerFilterModule.HOME_LIST_URL_STATE_KEYS,
      ) as Array<[string, string]>) {
        standAt(HOME_PATH);

        follow(
          homeRouteModule.getHomeListRoute(
            pageMap as Parameters<typeof homeRouteModule.getHomeListRoute>[0],
            undefined,
            { selectedOwnerKeys, ownerOperator: operator },
          ),
        );

        expect({ pageMap, asks: ownerFilterOf(chipsOn(listKey)) }).toEqual({
          pageMap,
          asks: homeFilter!.toJSON(),
        });
      }
    },
  );

  test("the SLOs at risk open with their Status and Enabled chips and the Owner chip, in the one parameter the list reads", () => {
    const route: string = homeRouteModule
      .getHomeListRoute(
        PageMap.SLOS,
        sloRouteModule.getSlosAtRiskQueryParams(),
        SRE_AND_ADA,
      )
      .toString();

    expect(route.split("slos-table-facets=")).toHaveLength(2);

    follow(
      homeRouteModule.getHomeListRoute(
        PageMap.SLOS,
        sloRouteModule.getSlosAtRiskQueryParams(),
        SRE_AND_ADA,
      ),
    );

    const chips: FacetSelectionState = chipsOn(SLOS_TABLE_ID);

    expect(chips.facetSelections[SLO_STATUS_FACET_KEY]).toEqual([
      SloStatus.AtRisk,
      SloStatus.BudgetExhausted,
    ]);
    expect(chips.facetSelections[SLO_ENABLED_FACET_KEY]).toEqual([
      SloEnabledFacetValue.Enabled,
    ]);
    expect(chips.selectedOwnerKeys).toEqual(SRE_AND_ADA.selectedOwnerKeys);
    expect(ownerFilterOf(chips)).toEqual(
      new OwnedBy({
        match: OwnedByMatch.AnyOf,
        userIds: [ADA_ID],
        teamIds: [SRE_TEAM_ID],
      }).toJSON(),
    );
  });

  test("percent-encodes the chips, as the list's reader needs", () => {
    const route: string = homeRouteModule
      .getHomeListRoute(PageMap.UNRESOLVED_INCIDENTS, undefined, SRE_AND_ADA)
      .toString();

    expect(route).toContain("?incidents-table-facets=");
    expect(route).not.toContain("{");
    expect(route).not.toContain('"');
    expect(route).toContain("%7B");
  });

  /*
   * The numbers counted everybody's, so a list that opens with the filters
   * its reader last set on it (#16266) is asked for whole.
   */
  test("not filtered, every link opens the whole list", () => {
    for (const pageMap of [
      ...Object.keys(ownerFilterModule.HOME_LIST_URL_STATE_KEYS),
      PageMap.HOME_SETUP_HEALTH,
    ]) {
      const page: Parameters<typeof homeRouteModule.getHomeListRoute>[0] =
        pageMap as Parameters<typeof homeRouteModule.getHomeListRoute>[0];

      const wholeList: string = `${pathOf(pageMap)}${
        rememberingListsModule.LISTS_THAT_REMEMBER.has(page)
          ? "?filters=none"
          : ""
      }`;

      expect(
        homeRouteModule.getHomeListRoute(page, undefined, null).toString(),
      ).toBe(wholeList);
      expect(homeRouteModule.getHomeListRoute(page).toString()).toBe(wholeList);
    }

    expect(
      homeRouteModule.getHomeListRoute(PageMap.UNRESOLVED_INCIDENTS).toString(),
    ).toBe(`${pathOf(PageMap.UNRESOLVED_INCIDENTS)}?filters=none`);

    expect(
      homeRouteModule
        .getHomeListRoute(
          PageMap.SLOS,
          sloRouteModule.getSlosAtRiskQueryParams(),
          null,
        )
        .toString(),
    ).toBe(sloRouteModule.getSlosAtRiskListRoute().toString());
  });

  test("a page with no Owner chip opens as it always did, filtered or not", () => {
    expect(
      ownerFilterModule.getOwnerFilteredListQuery({
        pageMap: PageMap.HOME_SETUP_HEALTH,
        query: { from: "home" },
        ownerFacets: SRE_AND_ADA,
      }),
    ).toEqual({ from: "home" });
    expect(
      ownerFilterModule.getOwnerFilteredListQuery({
        pageMap: PageMap.HOME_SETUP_HEALTH,
        ownerFacets: SRE_AND_ADA,
      }),
    ).toBeUndefined();
  });

  test("never changes the query or the selection it was given", () => {
    const query: Record<string, string> =
      sloRouteModule.getSlosAtRiskQueryParams();
    const queryBefore: string = JSON.stringify(query);
    const facets: {
      selectedOwnerKeys: Array<string>;
      ownerOperator: FilterOperator;
    } = {
      selectedOwnerKeys: [`team:${PAYMENTS_TEAM_ID}`],
      ownerOperator: "is",
    };

    const params: Record<string, string> | undefined =
      ownerFilterModule.getOwnerFilteredListQuery({
        pageMap: PageMap.SLOS,
        query: query,
        ownerFacets: facets,
      });

    expect(JSON.stringify(query)).toBe(queryBefore);
    expect(facets.selectedOwnerKeys).toEqual([`team:${PAYMENTS_TEAM_ID}`]);
    expect(params).not.toBe(query);
  });

  test("the filter a read sends is under the key every list's chip writes", () => {
    expect(OWNED_BY_QUERY_KEY).toBe("owners");
  });
});

// ─── Each list keeps its chips where Home writes them ──────────────────────

const DASHBOARD_SRC: string = path.join(
  __dirname,
  "../../FeatureSet/Dashboard/src",
);

function source(relative: string): string {
  return fs.readFileSync(path.join(DASHBOARD_SRC, relative), "utf8");
}

describe("each list keeps its chips under the key Home writes", () => {
  /*
   * A list reads its chips back from "<key>-facets", its key the table's
   * own unless the page that draws it gives it another (saveFilterProps'
   * tableId). A page that gave one would open Home's links unfiltered.
   */
  test.each([
    [
      "Active incidents",
      "Pages/Incidents/Unresolved.tsx",
      "IncidentsTable",
      "Components/Incident/IncidentsTable.tsx",
      "INCIDENTS_LIST_URL_STATE_KEY",
    ],
    [
      "Active alerts",
      "Pages/Alerts/Unresolved.tsx",
      "AlertsTable",
      "Components/Alert/AlertsTable.tsx",
      "ALERTS_LIST_URL_STATE_KEY",
    ],
    [
      "Not operational monitors",
      "Pages/Monitor/NotOperationalMonitors.tsx",
      "MonitorTable",
      "Components/Monitor/MonitorTable.tsx",
      "MONITORS_LIST_URL_STATE_KEY",
    ],
    [
      "Ongoing maintenance",
      "Pages/ScheduledMaintenanceEvents/Ongoing.tsx",
      "ScheduledMaintenanceTable",
      "Components/ScheduledMaintenance/ScheduledMaintenanceTable.tsx",
      "SCHEDULED_MAINTENANCE_LIST_URL_STATE_KEY",
    ],
  ])(
    "%s: the page draws its table with the table's own key",
    (
      _list: string,
      page: string,
      tableComponent: string,
      table: string,
      keyName: string,
    ) => {
      const pageSource: string = source(page);

      expect(pageSource).toContain(`<${tableComponent}`);
      expect(pageSource).not.toContain("saveFilterProps");
      expect(source(table)).toMatch(
        new RegExp(
          `tableUrlStateKey: string =\\s*props\\.saveFilterProps\\?\\.tableId \\|\\| ${keyName};`,
        ),
      );
      expect(source(table)).toMatch(/persistKey: tableUrlStateKey,/);
    },
  );

  test("every scheduled maintenance event: the page's own key", () => {
    expect(
      source("Pages/ScheduledMaintenanceEvents/ScheduledMaintenanceEvents.tsx"),
    ).toMatch(/tableId: ALL_SCHEDULED_MAINTENANCE_EVENTS_LIST_URL_STATE_KEY,/);
  });

  test("the SLOs: the list's own key", () => {
    expect(source("Pages/Slo/Slos.tsx")).toMatch(/persistKey: SLOS_TABLE_ID,/);
  });

  test("the keys are spelled as bookmarks and shared links already carry them", () => {
    expect([
      INCIDENTS_LIST_URL_STATE_KEY,
      ALERTS_LIST_URL_STATE_KEY,
      MONITORS_LIST_URL_STATE_KEY,
      SCHEDULED_MAINTENANCE_LIST_URL_STATE_KEY,
      ALL_SCHEDULED_MAINTENANCE_EVENTS_LIST_URL_STATE_KEY,
      SLOS_TABLE_ID,
    ]).toEqual([
      "incidents-table",
      "alerts-table",
      "monitors-table",
      "scheduled-maintenance-table",
      "all-scheduled-maintenance-events-table",
      "slos-table",
    ]);
  });
});
