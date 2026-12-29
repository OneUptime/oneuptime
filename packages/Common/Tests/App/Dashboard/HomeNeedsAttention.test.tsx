// UX rule: Docs/ux/README.md#a-products-first-page
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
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
 * Home's "Needs attention" card (Components/Home/NeedsAttention.tsx): what is
 * open in the project, by name - the incidents, alerts, monitors that are
 * not operational, SLOs whose budget is burning and maintenance in progress
 * - each row opening its record, each kind with "View all" into its list,
 * and whose each row is.
 *
 * The card draws what Home's batch read (HomeOverviewData); here it is handed
 * that data directly, as real model instances. react-i18next answers from the
 * REAL locale files.
 */

const LOCALES_DIR: string = path.join(
  __dirname,
  "../../../../App/FeatureSet/Dashboard/src/Locales",
);

type LocaleData = Record<string, unknown>;

function readLocale(code: string): LocaleData {
  return JSON.parse(
    fs.readFileSync(path.join(LOCALES_DIR, `${code}.json`), "utf8"),
  ) as LocaleData;
}

const EN: LocaleData = readLocale("en");
const DE: LocaleData = readLocale("de");
const AR: LocaleData = readLocale("ar");

let activeLocale: LocaleData = EN;

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (key: string, options?: unknown): string => {
          const flat: unknown = activeLocale[key];
          if (typeof flat === "string") {
            return flat;
          }
          return (
            (options as { defaultValue?: string } | undefined)?.defaultValue ??
            key
          );
        },
        i18n: {
          language:
            activeLocale === DE ? "de" : activeLocale === AR ? "ar" : "en",
        },
      };
    },
  };
});

jest.mock("../../../UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: () => {
        return currentProjectId;
      },
    },
  };
});

import {
  HomeList,
  HomeOverviewData,
  HomeRowWhose,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Home/HomeOverviewData";
import { HOME_ROW_CARD_BODY_CLASS_NAME } from "../../../../App/FeatureSet/Dashboard/src/Components/Home/HomeRowCard";
import NeedsAttention, {
  ALL_CLEAR_ACTIVE_PRODUCTS_DESCRIPTION,
  ALL_CLEAR_DESCRIPTION,
  ALL_CLEAR_TITLE,
  AttentionGroup,
  AttentionGroupKey,
  CENTERED_STATE_CLASS_NAME,
  getAttentionGroups,
  NOTHING_MONITORED_DESCRIPTION,
  NOTHING_MONITORED_TITLE,
  UNAVAILABLE_DESCRIPTION,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Home/NeedsAttention";
import { OWNERS_CLEAR_HEADLINE } from "../../../../App/FeatureSet/Dashboard/src/Components/Home/ProjectHealth";
import {
  COULD_NOT_LOAD_THIS_LIST,
  toHeadline,
} from "../../../UI/Components/Table/EmptyTableMessage";
import IconProp from "../../../Types/Icon/IconProp";
import { LINE_ALIGNED_AS_THE_PAGE_CLASS_NAME } from "../../../UI/Utils/LineDirection";
import { resolveFlex } from "../../ResponsiveFlexLayout";
import {
  describeHeightFill,
  resolveFlexGrow,
} from "../../ResponsiveHeightFill";
import {
  LAPTOP_WIDTH_IN_PX,
  PHONE_WIDTH_IN_PX,
  TABLET_WIDTH_IN_PX,
  WIDE_DESKTOP_WIDTH_IN_PX,
} from "../../ResponsiveVisibility";
import { ResourceOwnerEntry } from "../../../../App/FeatureSet/Dashboard/src/Components/ResourceOwners/OwnerEntry";
import PageMap from "../../../../App/FeatureSet/Dashboard/src/Utils/PageMap";
import RouteMap from "../../../../App/FeatureSet/Dashboard/src/Utils/RouteMap";
import AIInsight from "../../../Models/DatabaseModels/AIInsight";
import Alert from "../../../Models/DatabaseModels/Alert";
import AlertSeverity from "../../../Models/DatabaseModels/AlertSeverity";
import AlertState from "../../../Models/DatabaseModels/AlertState";
import DataSecurityIssue from "../../../Models/DatabaseModels/DataSecurityIssue";
import Incident from "../../../Models/DatabaseModels/Incident";
import IncidentSeverity from "../../../Models/DatabaseModels/IncidentSeverity";
import IncidentState from "../../../Models/DatabaseModels/IncidentState";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import MonitorStatus from "../../../Models/DatabaseModels/MonitorStatus";
import ScheduledMaintenance from "../../../Models/DatabaseModels/ScheduledMaintenance";
import ScheduledMaintenanceState from "../../../Models/DatabaseModels/ScheduledMaintenanceState";
import SecurityCase from "../../../Models/DatabaseModels/SecurityCase";
import SecurityCasePriority from "../../../Models/DatabaseModels/SecurityCasePriority";
import SecurityCaseStatus from "../../../Models/DatabaseModels/SecurityCaseStatus";
import SecurityPlaybookRun from "../../../Models/DatabaseModels/SecurityPlaybookRun";
import ServiceLevelObjective from "../../../Models/DatabaseModels/ServiceLevelObjective";
import Team from "../../../Models/DatabaseModels/Team";
import TelemetryException from "../../../Models/DatabaseModels/TelemetryException";
import User from "../../../Models/DatabaseModels/User";
import AIInsightSeverity from "../../../Types/AI/AIInsightSeverity";
import AIInsightStatus from "../../../Types/AI/AIInsightStatus";
import Color from "../../../Types/Color";
import { DataAttentionKind } from "../../../Types/DataObservability/DataObservabilityAttention";
import MonitorType from "../../../Types/Monitor/MonitorType";
import ObjectID from "../../../Types/ObjectID";
import SecuritySeverity from "../../../Types/SecuritySeverity";
import SloStatus from "../../../Types/ServiceLevelObjective/SloStatus";
import { createTranslator } from "../../../UI/Utils/TranslateTemplate";

const PROJECT_ID: string = "65f00000000000000000cccc";
let currentProjectId: ObjectID | null = new ObjectID(PROJECT_ID);

const NOW: Date = new Date("2026-10-13T12:00:00.000Z");
const MINUTE: number = 60 * 1000;
const HOUR: number = 60 * MINUTE;

function ago(milliseconds: number): Date {
  return new Date(NOW.getTime() - milliseconds);
}

function fromNow(milliseconds: number): Date {
  return new Date(NOW.getTime() + milliseconds);
}

function id(number: number): string {
  return `65f0000000000000000b${String(number).padStart(4, "0")}`;
}

function incident(data: {
  number: number;
  title?: string | undefined;
  severity?: string | undefined;
  state?: string | undefined;
  declaredAt?: Date | undefined;
}): Incident {
  return Object.assign(new Incident(), {
    _id: id(data.number),
    title: data.title,
    incidentNumber: data.number,
    incidentNumberWithPrefix: `INC-${data.number}`,
    declaredAt: data.declaredAt,
    incidentSeverity: data.severity
      ? Object.assign(new IncidentSeverity(), {
          name: data.severity,
          color: new Color("#dc2626"),
        })
      : undefined,
    currentIncidentState: data.state
      ? Object.assign(new IncidentState(), {
          name: data.state,
          color: new Color("#ef4444"),
        })
      : undefined,
  });
}

function alert(number: number, title: string, createdAt: Date): Alert {
  return Object.assign(new Alert(), {
    _id: id(1000 + number),
    title,
    alertNumber: number,
    alertNumberWithPrefix: `ALT-${number}`,
    createdAt,
    alertSeverity: Object.assign(new AlertSeverity(), {
      name: "High",
      color: new Color("#f97316"),
    }),
    currentAlertState: Object.assign(new AlertState(), {
      name: "Acknowledged",
      color: new Color("#f59e0b"),
    }),
  });
}

function monitor(number: number, name: string, status: string): Monitor {
  return Object.assign(new Monitor(), {
    _id: id(2000 + number),
    name,
    monitorType: MonitorType.API,
    currentMonitorStatus: Object.assign(new MonitorStatus(), {
      name: status,
      color: new Color("#ef4444"),
    }),
  });
}

function slo(
  number: number,
  name: string,
  status: SloStatus,
  remaining: number | undefined,
): ServiceLevelObjective {
  return Object.assign(new ServiceLevelObjective(), {
    _id: id(3000 + number),
    name,
    sloStatus: status,
    errorBudgetRemainingPercentage: remaining,
  });
}

function maintenance(
  number: number,
  title: string,
  endsAt: Date | undefined,
): ScheduledMaintenance {
  return Object.assign(new ScheduledMaintenance(), {
    _id: id(4000 + number),
    title,
    startsAt: ago(20 * MINUTE),
    endsAt,
    currentScheduledMaintenanceState: Object.assign(
      new ScheduledMaintenanceState(),
      { name: "Ongoing", color: new Color("#f59e0b") },
    ),
  });
}

function list<TModel>(items: Array<TModel>, count?: number): HomeList<TModel> {
  return { items, count: count ?? items.length };
}

function overview(overrides: Partial<HomeOverviewData> = {}): HomeOverviewData {
  return {
    activeIncidents: list<Incident>([]),
    activeAlerts: list<Alert>([]),
    notOperationalMonitors: list<Monitor>([]),
    ongoingMaintenance: list<ScheduledMaintenance>([]),
    slosNeedingAttention: list<ServiceLevelObjective>([]),
    totalMonitors: 4,
    totalSlos: 2,
    ...overrides,
  };
}

function busy(): HomeOverviewData {
  return overview({
    activeIncidents: list(
      [
        incident({
          number: 1042,
          title: "Checkout API returning 503 errors",
          severity: "SEV-1",
          state: "Investigating",
          declaredAt: ago(12 * MINUTE),
        }),
        incident({
          number: 1041,
          title: "Elevated latency on payment authorizations",
          severity: "SEV-2",
          state: "Identified",
          declaredAt: ago(47 * MINUTE),
        }),
      ],
      2,
    ),
    activeAlerts: list([alert(311, "CPU above 90% on orders-db-1", ago(HOUR))]),
    notOperationalMonitors: list([monitor(1, "Checkout API", "Offline")]),
    slosNeedingAttention: list([
      slo(1, "Checkout availability", SloStatus.AtRisk, 18.43),
      slo(2, "Search latency", SloStatus.BudgetExhausted, -30),
    ]),
    ongoingMaintenance: list([
      maintenance(1, "Database failover drill", fromNow(40 * MINUTE)),
    ]),
  });
}

function routeOf(pageMap: PageMap, modelId?: string): string {
  let route: string = RouteMap[pageMap]!.toString().replace(
    ":projectId",
    PROJECT_ID,
  );
  if (modelId) {
    route = route.replace(":id", modelId);
  }
  return route;
}

function renderCard(
  data: HomeOverviewData | null,
  isLoading: boolean = false,
): void {
  render(
    <MemoryRouter>
      <NeedsAttention data={data} isLoading={isLoading} now={NOW} />
    </MemoryRouter>,
  );
}

function rowsOf(groupKey: AttentionGroupKey): Array<HTMLElement> {
  return screen.queryAllByTestId(`home-attention-row-${groupKey}`);
}

function linkOf(element: HTMLElement): string {
  return element.closest("a")?.getAttribute("href") || "";
}

/*
 * The query of an address, read the way the list it opens reads it: each
 * parameter's value decoded and parsed, but for the word that asks for the
 * whole list. Nothing, when there is none.
 */
function listStateIn(href: string): Record<string, unknown> | null {
  const query: string = href.includes("?") ? href.split("?")[1]! : "";
  const params: URLSearchParams = new URLSearchParams(query);
  const names: Array<string> = Array.from(params.keys());

  if (names.length === 0) {
    return null;
  }

  return Object.fromEntries(
    names.map((name: string): [string, unknown] => {
      return [
        name,
        name === "filters"
          ? params.get(name)
          : JSON.parse(params.get(name) || "null"),
      ];
    }),
  );
}

// A list that remembers its reader's filters is asked for whole (#16266).
const WHOLE_LIST: Record<string, unknown> = { filters: "none" };

// The SLOs list's chips that show the SLOs at risk, as its bar reads them.
const SLOS_AT_RISK_STATE: Record<string, unknown> = {
  "slos-table-facets": {
    facetSelections: {
      sloEnabled: ["true"],
      sloStatus: ["At Risk", "Budget Exhausted"],
    },
    facetOperators: { sloEnabled: "is", sloStatus: "is" },
  },
};

beforeEach(() => {
  activeLocale = EN;
  currentProjectId = new ObjectID(PROJECT_ID);
});

afterEach(() => {
  cleanup();
});

describe("the groups", () => {
  test("only the kinds with something open, most urgent first", () => {
    renderCard(busy());

    const groups: Array<string> = screen
      .getAllByTestId(/^home-attention-group-[a-z]+$/)
      .map((element: HTMLElement): string => {
        return (element.getAttribute("data-testid") || "").replace(
          "home-attention-group-",
          "",
        );
      });

    expect(groups).toEqual([
      AttentionGroupKey.Incidents,
      AttentionGroupKey.Alerts,
      AttentionGroupKey.Monitors,
      AttentionGroupKey.Slos,
      AttentionGroupKey.Maintenance,
    ]);
  });

  test("a kind with nothing open is left out", () => {
    renderCard(
      overview({
        activeAlerts: list([alert(1, "Disk 85% full on logs-2", ago(HOUR))]),
      }),
    );

    expect(screen.getByTestId("home-attention-group-alerts")).toBeVisible();
    expect(screen.queryByTestId("home-attention-group-incidents")).toBeNull();
    expect(screen.queryByTestId("home-attention-group-monitors")).toBeNull();
    expect(screen.queryByTestId("home-attention-group-slos")).toBeNull();
    expect(screen.queryByTestId("home-attention-group-maintenance")).toBeNull();
  });

  /*
   * In the product the kind belongs to, with that product's side menu: Home
   * keeps no lists of its own (#6857), so Active alerts' View all is Alerts >
   * Active Alerts, never a page under Home. The SLOs list holds every SLO, so
   * the SLOs' View all opens it with its chips set to the SLOs at risk.
   */
  test("each kind says its total and opens its full list, in its own product", () => {
    renderCard(busy());

    const expected: Array<
      [
        AttentionGroupKey,
        string,
        PageMap,
        string,
        Record<string, unknown> | null,
      ]
    > = [
      [
        AttentionGroupKey.Incidents,
        "2",
        PageMap.UNRESOLVED_INCIDENTS,
        "incidents/unresolved",
        WHOLE_LIST,
      ],
      [
        AttentionGroupKey.Alerts,
        "1",
        PageMap.UNRESOLVED_ALERTS,
        "alerts/unresolved",
        WHOLE_LIST,
      ],
      [
        AttentionGroupKey.Monitors,
        "1",
        PageMap.MONITORS_INOPERATIONAL,
        "monitors/inoperational",
        WHOLE_LIST,
      ],
      [AttentionGroupKey.Slos, "2", PageMap.SLOS, "slos", SLOS_AT_RISK_STATE],
      [
        AttentionGroupKey.Maintenance,
        "1",
        PageMap.ONGOING_SCHEDULED_MAINTENANCE_EVENTS,
        "scheduled-maintenance-events/ongoing",
        null,
      ],
    ];

    for (const [key, count, pageMap, address, state] of expected) {
      expect(
        screen.getByTestId(`home-attention-group-${key}-count`),
      ).toHaveTextContent(count);
      const viewAll: HTMLElement = screen.getByTestId(
        `home-attention-group-${key}-view-all`,
      );
      expect(viewAll).toHaveTextContent("View all");

      const href: string = linkOf(viewAll);

      expect(href.split("?")[0]).toBe(routeOf(pageMap));
      expect(href.split("?")[0]).toBe(`/dashboard/${PROJECT_ID}/${address}`);
      expect(href).not.toContain("/home");
      expect({ key, state: listStateIn(href) }).toEqual({ key, state });
    }
  });

  test("more open than the card shows: View all says how many", () => {
    renderCard(
      overview({
        activeIncidents: list(
          [1, 2, 3, 4, 5].map((number: number): Incident => {
            return incident({ number, title: `Edge node ${number} down` });
          }),
          9,
        ),
      }),
    );

    expect(rowsOf(AttentionGroupKey.Incidents)).toHaveLength(5);
    expect(
      screen.getByTestId("home-attention-group-incidents-count"),
    ).toHaveTextContent("9");
    expect(
      screen.getByTestId("home-attention-group-incidents-view-all"),
    ).toHaveTextContent("View all 9");
  });

  test("the total open counts problems, not planned maintenance", () => {
    renderCard(busy());

    // 2 incidents + 1 alert + 1 monitor + 2 SLOs; the maintenance is planned.
    expect(screen.getByTestId("home-attention-total")).toHaveTextContent(
      "6 open",
    );
  });

  test("maintenance alone shows no open count", () => {
    renderCard(
      overview({
        ongoingMaintenance: list([
          maintenance(1, "Database failover drill", fromNow(40 * MINUTE)),
        ]),
      }),
    );

    expect(
      screen.getByTestId("home-attention-group-maintenance"),
    ).toBeVisible();
    expect(screen.queryByTestId("home-attention-total")).toBeNull();
  });
});

describe("the rows", () => {
  test("an incident: its title, number and severity, its state and when it was declared", () => {
    renderCard(busy());

    const [first]: Array<HTMLElement> = rowsOf(AttentionGroupKey.Incidents);
    expect(first).toHaveTextContent("Checkout API returning 503 errors");
    expect(first).toHaveTextContent("INC-1042 · SEV-1");
    expect(within(first!).getByTestId("pill")).toHaveTextContent(
      "Investigating",
    );
    expect(
      within(first!).getByTestId("home-attention-row-time"),
    ).toHaveTextContent("12 minutes ago");
    expect(linkOf(first!)).toBe(routeOf(PageMap.INCIDENT_VIEW, id(1042)));
  });

  test("the rows keep the batch's order: newest incident first", () => {
    renderCard(busy());

    expect(
      rowsOf(AttentionGroupKey.Incidents).map(
        (row: HTMLElement): string | null => {
          return row.getAttribute("data-id");
        },
      ),
    ).toEqual([id(1042), id(1041)]);
  });

  test("an alert opens the alert, with its number and severity", () => {
    renderCard(busy());

    const [row]: Array<HTMLElement> = rowsOf(AttentionGroupKey.Alerts);
    expect(row).toHaveTextContent("CPU above 90% on orders-db-1");
    expect(row).toHaveTextContent("ALT-311 · High");
    expect(row).toHaveTextContent("1 hour ago");
    expect(linkOf(row!)).toBe(routeOf(PageMap.ALERT_VIEW, id(1311)));
  });

  test("a monitor opens the monitor, with its type and status", () => {
    renderCard(busy());

    const [row]: Array<HTMLElement> = rowsOf(AttentionGroupKey.Monitors);
    expect(row).toHaveTextContent("Checkout API");
    expect(row).toHaveTextContent("API");
    expect(within(row!).getByTestId("pill")).toHaveTextContent("Offline");
    expect(linkOf(row!)).toBe(routeOf(PageMap.MONITOR_VIEW, id(2001)));
  });

  test("an SLO says how much budget is left, or that none is", () => {
    renderCard(busy());

    const [atRisk, exhausted]: Array<HTMLElement> = rowsOf(
      AttentionGroupKey.Slos,
    );
    expect(atRisk).toHaveTextContent("Checkout availability");
    expect(atRisk).toHaveTextContent("18.4% of the error budget left");
    expect(within(atRisk!).getByTestId("pill")).toHaveTextContent("At Risk");
    expect(exhausted).toHaveTextContent("No error budget left");
    expect(within(exhausted!).getByTestId("pill")).toHaveTextContent(
      "Budget Exhausted",
    );
    expect(linkOf(atRisk!)).toBe(routeOf(PageMap.SLO_VIEW, id(3001)));
  });

  test("maintenance in progress says when it ends", () => {
    renderCard(busy());

    const [row]: Array<HTMLElement> = rowsOf(AttentionGroupKey.Maintenance);
    expect(row).toHaveTextContent("Database failover drill");
    expect(row).toHaveTextContent("Ends in 40 minutes");
    expect(linkOf(row!)).toBe(
      routeOf(PageMap.SCHEDULED_MAINTENANCE_VIEW, id(4001)),
    );
  });

  test("a row without a title still reads as something to open", () => {
    renderCard(
      overview({
        activeIncidents: list([incident({ number: 7 })]),
      }),
    );

    const [row]: Array<HTMLElement> = rowsOf(AttentionGroupKey.Incidents);
    expect(row).toHaveTextContent("Untitled");
    expect(row).toHaveTextContent("INC-7");
  });

  test("the time's full date is in its tooltip", () => {
    renderCard(busy());

    const time: HTMLElement = within(
      rowsOf(AttentionGroupKey.Incidents)[0]!,
    ).getByTestId("home-attention-row-time");
    expect(time.getAttribute("title")).toMatch(/2026/);
  });

  test("keeps the compact status pill visible on mobile viewports instead of hiding it under sm (#11991)", () => {
    renderCard(busy());

    const firstRow: HTMLElement = rowsOf(AttentionGroupKey.Incidents)[0]!;
    const pillWrapper: HTMLElement = within(firstRow).getByTestId(
      "home-attention-row-pill",
    );

    expect(pillWrapper.className).not.toContain("max-sm:hidden");
    expect(pillWrapper.className).toContain("inline-flex");
    expect(within(pillWrapper).getByTestId("pill")).toHaveTextContent(
      "Investigating",
    );
  });
});

describe("whose each row is, and whether somebody is on it (#16255)", () => {
  const MAYA: ResourceOwnerEntry = {
    kind: "user",
    user: Object.assign(new User(), {
      _id: id(9001),
      name: "Maya Chen",
      email: "maya@acme-commerce.example",
    }),
  };
  const PLATFORM: ResourceOwnerEntry = {
    kind: "team",
    team: Object.assign(new Team(), { _id: id(9002), name: "Platform" }),
  };

  // One open incident, whose it is as given.
  function renderIncident(
    whose: HomeRowWhose | undefined,
    isCreatedState?: boolean | undefined,
  ): HTMLElement {
    const open: Incident = incident({
      number: 1042,
      title: "Checkout API returning 503 errors",
      state: isCreatedState ? "Created" : "Acknowledged",
    });
    open.currentIncidentState!.isCreatedState = isCreatedState as boolean;

    renderCard(
      overview({
        activeIncidents: {
          items: [open],
          count: 1,
          whose: whose ? { [id(1042)]: whose } : undefined,
        },
      }),
    );

    return rowsOf(AttentionGroupKey.Incidents)[0]!;
  }

  function titleOf(row: HTMLElement): HTMLElement {
    return within(row).getByText("Checkout API returning 503 errors");
  }

  // The bar at the row's edge, in its severity's colour.
  function barOf(row: HTMLElement): Element {
    return row.querySelector("[data-ou-pill-dot]")!;
  }

  test("its owner by name, and how many more there are, each named under the pointer", () => {
    const row: HTMLElement = renderIncident({
      owners: [MAYA, PLATFORM],
      isYours: false,
    });
    const owner: HTMLElement = within(row).getByTestId(
      "home-attention-row-owner",
    );

    expect(within(owner).getByText("Maya Chen")).toBeInTheDocument();
    expect(within(owner).getByText("+1")).toBeInTheDocument();
    expect(owner).toHaveAttribute("title", "Maya Chen, Platform");
    // Read aloud as a sentence, once.
    expect(within(owner).getByText("Owned by Maya Chen, Platform")).toHaveClass(
      "sr-only",
    );
    expect(
      within(owner).getByText("Maya Chen").closest("[aria-hidden]"),
    ).not.toBeNull();
  });

  test("a team by its name, and nothing after a single owner", () => {
    const row: HTMLElement = renderIncident({
      owners: [PLATFORM],
      isYours: false,
    });
    const owner: HTMLElement = within(row).getByTestId(
      "home-attention-row-owner",
    );

    expect(within(owner).getByText("Platform")).toBeInTheDocument();
    expect(owner.textContent).not.toContain("+");
  });

  test("a row nobody owns says so", () => {
    const row: HTMLElement = renderIncident({ owners: [], isYours: false });

    expect(
      within(row).getByTestId("home-attention-row-owner"),
    ).toHaveTextContent("No owner");
  });

  test("owners the reader may not see are not told as none", () => {
    for (const whose of [undefined, { isYours: false }]) {
      const row: HTMLElement = renderIncident(whose);

      expect(
        within(row).queryByTestId("home-attention-row-owner"),
      ).not.toBeInTheDocument();
      expect(row).not.toHaveTextContent("No owner");
      cleanup();
    }
  });

  test("Yours marks what its reader answers for, and nothing else", () => {
    const theirs: HTMLElement = renderIncident({
      owners: [MAYA],
      isYours: true,
    });

    expect(
      within(theirs).getByTestId("home-attention-row-yours"),
    ).toHaveTextContent("Yours");

    cleanup();

    const others: HTMLElement = renderIncident({
      owners: [PLATFORM],
      isYours: false,
    });

    expect(
      within(others).queryByTestId("home-attention-row-yours"),
    ).not.toBeInTheDocument();
  });

  test("what nobody is on stands out, and what somebody is on steps back", () => {
    const waiting: HTMLElement = renderIncident(undefined, true);

    expect(titleOf(waiting)).toHaveClass("font-semibold", "text-gray-900");
    expect(barOf(waiting)).not.toHaveClass("opacity-40");
    // In words too, never by its look alone.
    expect(
      within(waiting).getByTestId("home-attention-row-pill"),
    ).toHaveTextContent("Created");

    cleanup();

    const pickedUp: HTMLElement = renderIncident(undefined, false);

    expect(titleOf(pickedUp)).toHaveClass("text-gray-600");
    expect(titleOf(pickedUp)).not.toHaveClass("font-semibold");
    expect(barOf(pickedUp)).toHaveClass("opacity-40");
    expect(
      within(pickedUp).getByTestId("home-attention-row-pill"),
    ).toHaveTextContent("Acknowledged");
  });

  test("a state that does not say is not drawn as picked up", () => {
    const row: HTMLElement = renderIncident(undefined, undefined);

    expect(titleOf(row)).toHaveClass("font-medium", "text-gray-900");
    expect(barOf(row)).not.toHaveClass("opacity-40");
  });

  test("what nobody acknowledges - a monitor, an SLO, maintenance - has its owner and no such look", () => {
    const checkout: Monitor = monitor(1, "Checkout API", "Offline");
    const availability: ServiceLevelObjective = slo(
      1,
      "Checkout availability",
      SloStatus.AtRisk,
      18,
    );
    const drill: ScheduledMaintenance = maintenance(
      1,
      "Database failover drill",
      undefined,
    );

    renderCard(
      overview({
        notOperationalMonitors: {
          items: [checkout],
          count: 1,
          whose: { [checkout._id!]: { owners: [MAYA], isYours: true } },
        },
        slosNeedingAttention: {
          items: [availability],
          count: 1,
          whose: { [availability._id!]: { owners: [], isYours: false } },
        },
        ongoingMaintenance: {
          items: [drill],
          count: 1,
          whose: { [drill._id!]: { owners: [PLATFORM], isYours: false } },
        },
      }),
    );

    for (const [key, title, owner, isYours] of [
      [AttentionGroupKey.Monitors, "Checkout API", "Maya Chen", true],
      [AttentionGroupKey.Slos, "Checkout availability", "No owner", false],
      [
        AttentionGroupKey.Maintenance,
        "Database failover drill",
        "Platform",
        false,
      ],
    ] as Array<[AttentionGroupKey, string, string, boolean]>) {
      const row: HTMLElement = rowsOf(key)[0]!;

      expect(within(row).getByText(title)).toHaveClass("font-medium");
      expect(
        within(row).getByTestId("home-attention-row-owner"),
      ).toHaveTextContent(owner);
      expect(
        Boolean(within(row).queryByTestId("home-attention-row-yours")),
      ).toBe(isYours);
    }
  });

  test("the row stays one link: nothing in it is pressed on its own", () => {
    const row: HTMLElement = renderIncident(
      { owners: [MAYA, PLATFORM], isYours: true },
      true,
    );

    expect(linkOf(row)).toBe(routeOf(PageMap.INCIDENT_VIEW, id(1042)));
    expect(
      row.closest("a")!.querySelectorAll("a, button, [tabindex], [role]"),
    ).toHaveLength(0);
  });

  test("in the reader's own words", () => {
    activeLocale = DE;

    const row: HTMLElement = renderIncident({
      owners: [MAYA, PLATFORM],
      isYours: true,
    });

    expect(
      within(row).getByTestId("home-attention-row-yours"),
    ).toHaveTextContent("Für Sie");
    expect(
      within(row).getByText("Eigentümer: Maya Chen, Platform"),
    ).toBeInTheDocument();

    cleanup();

    expect(renderIncident({ owners: [], isYours: false })).toHaveTextContent(
      "Kein Eigentümer",
    );

    activeLocale = EN;
  });
});

/*
 * The kind picked above the list is kept in Home's address beside the Owner
 * chip, so that a reload, Back and Home's own memory bring it back (#16266).
 */
describe("the kind picked above the list (#16266)", () => {
  const HOME_PATH: string = `/dashboard/${PROJECT_ID}/home/`;

  function Card(props: { data: HomeOverviewData | null }): React.ReactElement {
    return (
      <MemoryRouter>
        <NeedsAttention
          data={props.data}
          isLoading={props.data === null}
          now={NOW}
        />
      </MemoryRouter>
    );
  }

  function openHome(
    query: string,
    data: HomeOverviewData | null,
  ): (next: HomeOverviewData | null) => void {
    window.history.replaceState(null, "", `${HOME_PATH}${query}`);
    const { rerender } = render(<Card data={data} />);

    return (next: HomeOverviewData | null): void => {
      rerender(<Card data={next} />);
    };
  }

  function pickKind(key: AttentionGroupKey | "all"): void {
    fireEvent.click(screen.getByTestId(`home-attention-filter-${key}`));
  }

  function listedKinds(): Array<AttentionGroupKey> {
    return Object.values(AttentionGroupKey).filter(
      (key: AttentionGroupKey): boolean => {
        return rowsOf(key).length > 0;
      },
    );
  }

  const EVERY_KIND: Array<AttentionGroupKey> = [
    AttentionGroupKey.Incidents,
    AttentionGroupKey.Alerts,
    AttentionGroupKey.Monitors,
    AttentionGroupKey.Slos,
    AttentionGroupKey.Maintenance,
  ];

  afterEach(() => {
    window.history.replaceState(null, "", "/");
  });

  test("goes into the address, and All takes it out again", () => {
    openHome("?home-facets=%7B%7D", busy());
    expect(listedKinds()).toEqual(EVERY_KIND);

    pickKind(AttentionGroupKey.Alerts);
    expect(listedKinds()).toEqual([AttentionGroupKey.Alerts]);
    expect(window.location.search).toBe("?home-facets=%7B%7D&attention=alerts");

    pickKind("all");
    expect(listedKinds()).toEqual(EVERY_KIND);
    expect(window.location.search).toBe("?home-facets=%7B%7D");
  });

  test("Home opens on the kind its address names, with its chip pressed", () => {
    openHome("?attention=alerts", busy());

    expect(listedKinds()).toEqual([AttentionGroupKey.Alerts]);
    expect(screen.getByTestId("home-attention-filter-alerts")).toHaveAttribute(
      "aria-pressed",
      "true",
    );
  });

  test("a kind nobody has heard of is every kind", () => {
    openHome("?attention=everything", busy());

    expect(listedKinds()).toEqual(EVERY_KIND);
  });

  test("with none of the kind open any more, every kind is listed, and stays so until one is picked", () => {
    const withoutAlerts: HomeOverviewData = {
      ...busy(),
      activeAlerts: list<Alert>([]),
    };
    const update: (next: HomeOverviewData | null) => void = openHome(
      "?attention=alerts",
      null,
    );
    // Nobody knows yet that there is none.
    expect(window.location.search).toBe("?attention=alerts");

    update(withoutAlerts);
    expect(listedKinds()).toContain(AttentionGroupKey.Incidents);
    expect(window.location.search).toBe("");

    // The next alert to open does not take the incidents off the list.
    update(busy());
    expect(listedKinds()).toEqual(EVERY_KIND);
  });

  test("a kind that is read after the rest is waited for", () => {
    const exception: TelemetryException = Object.assign(
      new TelemetryException(),
      { _id: id(104), exceptionType: "TypeError", lastSeenAt: ago(MINUTE) },
    );
    const update: (next: HomeOverviewData | null) => void = openHome(
      "?attention=exceptions",
      busy(),
    );
    expect(window.location.search).toBe("?attention=exceptions");

    update({
      ...busy(),
      unresolvedExceptions: { items: [exception], count: 1 },
    });
    expect(listedKinds()).toEqual([AttentionGroupKey.Exceptions]);

    cleanup();
    openHome("?attention=exceptions", {
      ...busy(),
      unresolvedExceptions: { items: [], count: 0 },
    });
    expect(listedKinds()).toEqual(EVERY_KIND);
    expect(window.location.search).toBe("");
  });
});

describe("nothing open", () => {
  /*
   * Each state with nothing to list is the product's empty state - the one
   * every list draws (TableEmptyState) - so "Nothing needs your attention"
   * reads like "No active incidents" on the list a number opens.
   */
  function emptyStateIn(wrapper: HTMLElement): HTMLElement {
    return within(wrapper).getByTestId(/^home-attention-[a-z]+-state$/);
  }

  test("with monitors: nothing needs your attention, as the lists say all is clear", () => {
    renderCard(overview());

    const empty: HTMLElement = screen.getByTestId("home-attention-empty");
    const state: HTMLElement = emptyStateIn(empty);

    expect(empty).toHaveAttribute("data-state", "all-clear");
    expect(state).toHaveAttribute("data-testid", "home-attention-empty-state");
    expect(state).toHaveAttribute("data-empty-state-kind", "all-clear");
    expect(
      within(state).getByTestId("home-attention-empty-state-title"),
    ).toHaveTextContent(ALL_CLEAR_TITLE);
    expect(
      within(state).getByTestId("home-attention-empty-state-description"),
    ).toHaveTextContent(ALL_CLEAR_DESCRIPTION);
    // The green check, as on every all-clear list.
    expect(
      within(state)
        .getByTestId("home-attention-empty-state-illustration")
        .querySelector("[data-icon]"),
    ).toHaveAttribute("data-icon", IconProp.CheckCircle);
    expect(screen.queryByTestId("home-attention-total")).toBeNull();
    expect(screen.queryByTestId("home-attention-groups")).toBeNull();
  });

  test("with nothing monitored: says where problems will show, not that all is clear", () => {
    renderCard(overview({ totalMonitors: 0 }));

    const empty: HTMLElement = screen.getByTestId("home-attention-empty");
    const state: HTMLElement = emptyStateIn(empty);

    expect(empty).toHaveAttribute("data-state", "nothing-monitored");
    // "Nothing here yet", in the kind a list with nothing created yet draws.
    expect(state).toHaveAttribute("data-empty-state-kind", "empty");
    expect(
      within(state)
        .getByTestId("home-attention-empty-state-illustration")
        .querySelector("[data-icon]"),
    ).toHaveAttribute("data-icon", IconProp.Inbox);
    expect(
      within(state).getByTestId("home-attention-empty-state-title"),
    ).toHaveTextContent(NOTHING_MONITORED_TITLE);
    expect(
      within(state).getByTestId("home-attention-empty-state-description"),
    ).toHaveTextContent(NOTHING_MONITORED_DESCRIPTION);
    expect(empty).not.toHaveTextContent(ALL_CLEAR_TITLE);
    // Nothing to create from here: the checklist and Create do that.
    expect(within(empty).queryByRole("button")).toBeNull();
  });

  test("filtered by owner: nothing matches, and the filter is cleared right there (#16266)", () => {
    let cleared: number = 0;

    render(
      <MemoryRouter>
        <NeedsAttention
          data={overview()}
          isLoading={false}
          now={NOW}
          isFilteredByOwner={true}
          onClearOwnerFilter={() => {
            cleared++;
          }}
        />
      </MemoryRouter>,
    );

    const empty: HTMLElement = screen.getByTestId("home-attention-empty");

    expect(empty).toHaveTextContent(OWNERS_CLEAR_HEADLINE);
    // Never as if all were well: other teams' work is not listed.
    expect(empty).not.toHaveTextContent(ALL_CLEAR_TITLE);

    fireEvent.click(
      within(empty).getByRole("button", { name: "Clear Filters" }),
    );
    expect(cleared).toBe(1);
  });

  test("while loading, placeholders", () => {
    renderCard(null, true);

    expect(screen.getByTestId("home-attention-loading")).toBeInTheDocument();
    expect(screen.queryByTestId("home-attention-empty")).toBeNull();
    expect(screen.queryByTestId("home-attention-unavailable")).toBeNull();
  });

  test("when the batch failed: the list could not be loaded, and Try again above loads it", () => {
    renderCard(null, false);

    const unavailable: HTMLElement = screen.getByTestId(
      "home-attention-unavailable",
    );
    const state: HTMLElement = emptyStateIn(unavailable);

    expect(state).toHaveAttribute(
      "data-testid",
      "home-attention-unavailable-state",
    );
    expect(state).toHaveAttribute("data-empty-state-kind", "error");
    // The sentence every list uses, drawn as a heading: no full stop.
    expect(COULD_NOT_LOAD_THIS_LIST).toBe("Couldn't load this list.");
    expect(
      within(state).getByTestId("home-attention-unavailable-state-title"),
    ).toHaveTextContent(/^Couldn't load this list$/);
    expect(
      within(state).getByTestId("home-attention-unavailable-state-description"),
    ).toHaveTextContent(UNAVAILABLE_DESCRIPTION);
    expect(UNAVAILABLE_DESCRIPTION).toBe("Use Try again above to load it.");
    /*
     * The list fails only when Home's first read did, and then the health
     * card above offers Try again - there is no Refresh to point at.
     */
    expect(unavailable).not.toHaveTextContent("Refresh");
    expect(screen.queryByTestId("home-attention-empty")).toBeNull();
  });
});

/*
 * On Home the card shares a row with "Your project" (Pages/Home/Home.tsx),
 * and either side can be the taller. "We have quite a bit of empty space
 * between cards": the card used to end with its content, so a short one left
 * bare page under it. It is now as tall as the box it is in.
 */
describe("the card in its row", () => {
  const WIDTHS: Array<number> = [
    PHONE_WIDTH_IN_PX,
    TABLET_WIDTH_IN_PX,
    LAPTOP_WIDTH_IN_PX,
    WIDE_DESKTOP_WIDTH_IN_PX,
  ];

  function body(): HTMLElement {
    return screen
      .getByTestId("home-needs-attention")
      .querySelector('[data-testid="card"] > div > div > div:last-child')!;
  }

  test("the card runs to the bottom of the box it is in", () => {
    renderCard(busy());

    const card: HTMLElement = within(
      screen.getByTestId("home-needs-attention"),
    ).getByTestId("card");

    expect(card).toHaveAttribute("data-fill-height", "true");
    expect(card).toHaveClass("h-full");
    // Its body is the column the states grow in.
    expect(body()).toHaveClass("flex", "flex-1", "flex-col");
  });

  test.each([
    ["all clear", overview(), "home-attention-empty"],
    [
      "nothing monitored",
      overview({ totalMonitors: 0 }),
      "home-attention-empty",
    ],
    ["the list failed", null, "home-attention-unavailable"],
  ] as Array<[string, HomeOverviewData | null, string]>)(
    "%s: the state takes the room the card has and sits in its middle, at every width",
    (_label: string, data: HomeOverviewData | null, testId: string) => {
      renderCard(data);

      const wrapper: HTMLElement = screen.getByTestId(testId);
      const className: string = wrapper.getAttribute("class") || "";

      expect(className).toBe(CENTERED_STATE_CLASS_NAME);
      expect(wrapper.parentElement).toBe(body());

      for (const width of WIDTHS) {
        // It grows into the body's column...
        expect(describeHeightFill(wrapper, width)).toBeNull();
        expect(resolveFlexGrow(wrapper, width)).toBe(1);
        // ...and is itself a column that centres what it holds.
        expect(resolveFlex(className, width, "flex-direction")).toBe("column");
        expect(resolveFlex(className, width, "justify-content")).toBe("center");
      }

      // Across the card too: the empty state centres its own lines.
      const state: HTMLElement = within(wrapper).getByTestId(
        /^home-attention-[a-z]+-state$/,
      );
      expect(state).toHaveClass("items-center", "text-center");
    },
  );

  test("a list keeps its rows at the top, with any room under them", () => {
    renderCard(
      overview({
        ongoingMaintenance: list([
          maintenance(1, "Database failover drill", fromNow(40 * MINUTE)),
        ]),
      }),
    );

    const groups: HTMLElement = screen.getByTestId("home-attention-groups");

    expect(groups.parentElement).toBe(body());
    expect(body().firstElementChild).toBe(groups);
    for (const width of WIDTHS) {
      // It does not grow, so it ends with its last row, at the top.
      expect(resolveFlexGrow(groups, width)).toBe(0);
    }
    expect(groups).not.toHaveClass("justify-center");
    expect(screen.queryByTestId("home-attention-empty")).toBeNull();
  });

  test("the placeholders sit at the top while the batch loads", () => {
    renderCard(null, true);

    const loading: HTMLElement = screen.getByTestId("home-attention-loading");

    expect(body().firstElementChild).toBe(loading);
    expect(resolveFlexGrow(loading, LAPTOP_WIDTH_IN_PX)).toBe(0);
  });

  /*
   * The header has its divider in every state - the placeholders included,
   * which used to draw none - so nothing is added under the header when the
   * batch lands. And the body starts as far under the header as the bodies
   * of the cards beside it in Home's row, so the dividers under their
   * headers run on one line across the row (it started 4px further down).
   */
  test.each([
    ["the placeholders", null, true, "home-attention-loading"],
    ["the list", busy(), false, "home-attention-groups"],
    ["all clear", overview(), false, "home-attention-empty"],
    [
      "nothing monitored",
      overview({ totalMonitors: 0 }),
      false,
      "home-attention-empty",
    ],
    ["the list failed", null, false, "home-attention-unavailable"],
  ] as Array<[string, HomeOverviewData | null, boolean, string]>)(
    "%s: right under the header's divider, which starts where the row's other cards start theirs",
    (
      _label: string,
      data: HomeOverviewData | null,
      isLoading: boolean,
      testId: string,
    ) => {
      renderCard(data, isLoading);

      const first: Element | null = body().firstElementChild;

      expect(first).toBe(screen.getByTestId(testId));
      expect(first).toHaveClass("border-t", "border-gray-100");
      expect(body()).toHaveClass(...HOME_ROW_CARD_BODY_CLASS_NAME.split(" "));
      expect(body()).not.toHaveClass("mt-4");
    },
  );
});

describe("getAttentionGroups", () => {
  const ENGLISH: ReturnType<typeof createTranslator> = createTranslator(
    undefined,
    "en",
  );

  test("each group's rows are the batch's rows, and its count the batch's total", () => {
    const groups: Array<AttentionGroup> = getAttentionGroups(busy(), ENGLISH);

    expect(
      groups.map((group: AttentionGroup): [string, number, number] => {
        return [group.key, group.rows.length, group.count];
      }),
    ).toEqual([
      ["incidents", 2, 2],
      ["alerts", 1, 1],
      ["monitors", 1, 1],
      ["slos", 2, 2],
      ["maintenance", 1, 1],
    ]);
  });

  test("an empty project has no groups", () => {
    expect(getAttentionGroups(overview(), ENGLISH)).toEqual([]);
  });
});

describe("in German", () => {
  function german(english: string): string {
    const value: unknown = DE[english];
    expect([english, typeof value]).toEqual([english, "string"]);
    expect(value).not.toBe(english);
    return value as string;
  }

  test("the group titles, View all and the times are in German", () => {
    activeLocale = DE;
    renderCard(busy());

    expect(
      screen.getByTestId("home-attention-group-incidents"),
    ).toHaveTextContent(german("Active incidents"));
    expect(
      screen.getByTestId("home-attention-group-alerts-view-all"),
    ).toHaveTextContent(german("View all"));
    expect(
      within(rowsOf(AttentionGroupKey.Incidents)[0]!).getByTestId(
        "home-attention-row-time",
      ),
    ).toHaveTextContent("vor 12 Minuten");
  });

  test("the empty state is in German", () => {
    activeLocale = DE;
    renderCard(overview());

    expect(screen.getByTestId("home-attention-empty")).toHaveTextContent(
      german(ALL_CLEAR_TITLE),
    );
    expect(screen.getByTestId("home-attention-empty")).toHaveTextContent(
      german(ALL_CLEAR_DESCRIPTION),
    );
  });

  test("a list that could not be loaded says so, and where to try again, in German", () => {
    activeLocale = DE;
    renderCard(null, false);

    const unavailable: HTMLElement = screen.getByTestId(
      "home-attention-unavailable",
    );

    expect(
      within(unavailable).getByTestId("home-attention-unavailable-state-title"),
    ).toHaveTextContent(toHeadline(german(COULD_NOT_LOAD_THIS_LIST)));
    expect(
      within(unavailable).getByTestId(
        "home-attention-unavailable-state-description",
      ),
    ).toHaveTextContent(german(UNAVAILABLE_DESCRIPTION));
  });
});

/*
 * A title cut short in a line read right to left lost its start: on an
 * Arabic page an English incident title ended in "...returning 503 errors"
 * with its first words gone. A title that reads the other way from the page
 * gets a line of its own direction, so it is cut at its own end, and stands
 * where the page's lines start, under the rows' other titles
 * (LineDirection). A title that reads as the page does is drawn as before.
 */
describe("a title that reads the other way from the page", () => {
  const ARABIC_TITLE: string = "تعطل واجهة الدفع";

  function titleOf(row: HTMLElement, title: string): HTMLElement {
    return within(row).getByText(title);
  }

  test("an English title on an Arabic page reads left to right, standing where the page's lines start", () => {
    activeLocale = AR;
    renderCard(busy());

    const title: HTMLElement = titleOf(
      rowsOf(AttentionGroupKey.Incidents)[0]!,
      "Checkout API returning 503 errors",
    );

    expect(title).toHaveAttribute("dir", "ltr");
    expect(title).toHaveClass(
      "block",
      "truncate",
      LINE_ALIGNED_AS_THE_PAGE_CLASS_NAME,
    );
  });

  test("so does every kind's: an alert, a monitor, an SLO and maintenance", () => {
    activeLocale = AR;
    renderCard(busy());

    const titles: Array<[AttentionGroupKey, string]> = [
      [AttentionGroupKey.Alerts, "CPU above 90% on orders-db-1"],
      [AttentionGroupKey.Monitors, "Checkout API"],
      [AttentionGroupKey.Slos, "Checkout availability"],
      [AttentionGroupKey.Maintenance, "Database failover drill"],
    ];

    for (const [groupKey, text] of titles) {
      const title: HTMLElement = titleOf(rowsOf(groupKey)[0]!, text);

      expect([text, title.getAttribute("dir")]).toEqual([text, "ltr"]);
      expect([
        text,
        title.classList.contains(LINE_ALIGNED_AS_THE_PAGE_CLASS_NAME),
      ]).toEqual([text, true]);
    }
  });

  test("an Arabic title on an Arabic page is drawn as it always was", () => {
    activeLocale = AR;
    renderCard(
      overview({
        activeIncidents: list([
          incident({ number: 9, title: ARABIC_TITLE, state: "Investigating" }),
        ]),
      }),
    );

    const title: HTMLElement = titleOf(
      rowsOf(AttentionGroupKey.Incidents)[0]!,
      ARABIC_TITLE,
    );

    expect(title).not.toHaveAttribute("dir");
    expect(title).not.toHaveClass(LINE_ALIGNED_AS_THE_PAGE_CLASS_NAME);
    expect(title).toHaveClass("block", "truncate");
  });

  test("on an English page an English title is drawn as it always was, and an Arabic one reads right to left", () => {
    renderCard(
      overview({
        activeIncidents: list([
          incident({ number: 9, title: ARABIC_TITLE, state: "Investigating" }),
          incident({
            number: 8,
            title: "Checkout API returning 503 errors",
            state: "Investigating",
          }),
        ]),
      }),
    );

    const [arabicRow, englishRow]: Array<HTMLElement> = rowsOf(
      AttentionGroupKey.Incidents,
    );
    const arabic: HTMLElement = titleOf(arabicRow!, ARABIC_TITLE);
    const english: HTMLElement = titleOf(
      englishRow!,
      "Checkout API returning 503 errors",
    );

    expect(arabic).toHaveAttribute("dir", "rtl");
    expect(arabic).toHaveClass(LINE_ALIGNED_AS_THE_PAGE_CLASS_NAME);
    expect(english).not.toHaveAttribute("dir");
    expect(english).not.toHaveClass(LINE_ALIGNED_AS_THE_PAGE_CLASS_NAME);
  });

  test("a row without a title says so in the page's words, as a line of the page", () => {
    activeLocale = AR;
    renderCard(overview({ activeIncidents: list([incident({ number: 7 })]) }));

    const untitled: unknown = AR["Untitled"];
    expect(typeof untitled).toBe("string");
    expect(untitled).not.toBe("Untitled");

    const title: HTMLElement = titleOf(
      rowsOf(AttentionGroupKey.Incidents)[0]!,
      untitled as string,
    );

    expect(title).not.toHaveAttribute("dir");
    expect(title).not.toHaveClass(LINE_ALIGNED_AS_THE_PAGE_CLASS_NAME);
  });

  test("a title of numbers alone reads as the page does", () => {
    activeLocale = AR;
    renderCard(
      overview({
        activeIncidents: list([incident({ number: 6, title: "503 / 504" })]),
      }),
    );

    const title: HTMLElement = titleOf(
      rowsOf(AttentionGroupKey.Incidents)[0]!,
      "503 / 504",
    );

    expect(title).not.toHaveAttribute("dir");
  });
});

describe("the project's setup (Setup health, #6812)", () => {
  function renderWithSetup(
    data: HomeOverviewData | null,
    setupHealthCount: number | null | undefined,
  ): void {
    render(
      <MemoryRouter>
        <NeedsAttention
          data={data}
          isLoading={false}
          now={NOW}
          setupHealthCount={setupHealthCount}
        />
      </MemoryRouter>,
    );
  }

  beforeEach(() => {
    activeLocale = EN;
  });

  test("things that need a look end the card with Setup, opening Setup health from Home", () => {
    renderWithSetup(
      overview({
        activeIncidents: list([incident({ number: 1, title: "Down" })]),
      }),
      3,
    );

    const setup: HTMLElement = screen.getByTestId("home-attention-group-setup");

    expect(setup).toHaveTextContent("Setup");
    expect(
      screen.getByTestId("home-attention-group-setup-count"),
    ).toHaveTextContent("3");

    const row: HTMLElement = screen.getByTestId("home-attention-row-setup");

    expect(row).toHaveTextContent("3 things in your setup need a look.");
    expect(linkOf(row)).toBe(
      `/dashboard/${PROJECT_ID}/home/setup-health?from=home`,
    );

    // After what is open now.
    const incidents: HTMLElement = screen.getByTestId(
      `home-attention-group-${AttentionGroupKey.Incidents}`,
    );

    expect(
      incidents.compareDocumentPosition(setup) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    // The open count counts problems, never the setup.
    expect(screen.getByTestId("home-attention-total")).toHaveTextContent(
      "1 open",
    );
  });

  test("one thing is said in the singular", () => {
    renderWithSetup(overview(), 1);

    expect(screen.getByTestId("home-attention-row-setup")).toHaveTextContent(
      "1 thing in your setup needs a look.",
    );
  });

  test("nothing open and something in the setup: the card is the Setup section, never all clear", () => {
    renderWithSetup(overview(), 2);

    expect(screen.getByTestId("home-attention-groups")).toBeInTheDocument();
    expect(
      screen.getByTestId("home-attention-group-setup"),
    ).toBeInTheDocument();
    expect(screen.queryByTestId("home-attention-empty")).toBeNull();
    expect(screen.queryByText(ALL_CLEAR_TITLE)).toBeNull();
    expect(screen.queryByTestId("home-attention-total")).toBeNull();
  });

  test.each([
    ["nothing in the setup", 0],
    ["no count read", null],
    ["no count asked for", undefined],
  ])(
    "%s: no Setup section, and the card is as it always was",
    (_label: string, count: number | null | undefined) => {
      renderWithSetup(overview(), count);

      expect(screen.queryByTestId("home-attention-group-setup")).toBeNull();
      expect(screen.getByTestId("home-attention-empty")).toHaveAttribute(
        "data-state",
        "all-clear",
      );
    },
  );

  test("in German, the section and its line are in the reader's words", () => {
    activeLocale = DE;
    renderWithSetup(overview(), 3);

    const row: HTMLElement = screen.getByTestId("home-attention-row-setup");

    expect(row).not.toHaveTextContent("things in your setup need a look");
    expect(row).toHaveTextContent("3");
  });
});

describe("product-aware empty state and non-monitor signals (#11668)", () => {
  test("zero synthetic monitors with active products shows All Clear instead of Nothing Monitored", () => {
    render(
      <MemoryRouter>
        <NeedsAttention
          data={overview({ totalMonitors: 0 })}
          isLoading={false}
          now={NOW}
          activeProductsCount={2}
        />
      </MemoryRouter>,
    );

    const empty: HTMLElement = screen.getByTestId("home-attention-empty");
    expect(empty).toHaveAttribute("data-state", "all-clear");
    expect(empty).toHaveTextContent(ALL_CLEAR_TITLE);
    expect(empty).toHaveTextContent(ALL_CLEAR_ACTIVE_PRODUCTS_DESCRIPTION);
    expect(empty).not.toHaveTextContent(NOTHING_MONITORED_TITLE);
  });

  test("renders open security cases, pending playbook approvals, data security issues, data observability issues, unresolved exceptions, and new AI insights", () => {
    const secCase: SecurityCase = Object.assign(new SecurityCase(), {
      _id: id(101),
      title: "Suspicious root login",
      caseNumber: 12,
      caseNumberWithPrefix: "SEC-12",
      lastDetectedAt: ago(15 * MINUTE),
      securityCasePriority: Object.assign(new SecurityCasePriority(), {
        name: "Critical",
        color: new Color("#dc2626"),
      }),
      securityCaseStatus: Object.assign(new SecurityCaseStatus(), {
        name: "New",
        color: new Color("#ef4444"),
      }),
    });

    const approval: SecurityPlaybookRun = Object.assign(
      new SecurityPlaybookRun(),
      {
        _id: id(102),
        playbookName: "Block Compromised IP",
        securityCaseId: new ObjectID(id(101)),
        createdAt: ago(10 * MINUTE),
        securityCase: secCase,
      },
    );

    const dataSecIssue: DataSecurityIssue = Object.assign(
      new DataSecurityIssue(),
      {
        _id: id(103),
        title: "Unencrypted PII bucket",
        severity: SecuritySeverity.Critical,
        riskScore: 92,
        lastDetectedAt: ago(30 * MINUTE),
      },
    );

    const exception: TelemetryException = Object.assign(
      new TelemetryException(),
      {
        _id: id(104),
        exceptionType: "TypeError",
        message: "Cannot read properties of undefined",
        occuranceCount: 42,
        unhandled: true,
        lastSeenAt: ago(5 * MINUTE),
      },
    );

    const aiInsight: AIInsight = Object.assign(new AIInsight(), {
      _id: id(105),
      title: "Checkout latency regression detected",
      severity: AIInsightSeverity.High,
      status: AIInsightStatus.ActionRequired,
      createdAt: ago(20 * MINUTE),
    });

    render(
      <MemoryRouter>
        <NeedsAttention
          data={overview({
            totalMonitors: 0,
            openSecurityCases: { items: [secCase], count: 1 },
            pendingSecurityApprovals: { items: [approval], count: 1 },
            openDataSecurityIssues: { items: [dataSecIssue], count: 1 },
            openDataObservabilityIssues: {
              items: [
                {
                  kind: DataAttentionKind.TableLate,
                  name: "analytics.orders",
                  where: "prod-warehouse",
                  message: null,
                  overdueBySeconds: 3600,
                  since: ago(HOUR).toISOString(),
                  dataStoreId: id(201),
                  dataAssetId: id(202),
                  dataPipelineId: null,
                  dataCheckId: null,
                  dataProductId: null,
                  dataReconciliationId: null,
                  alert: null,
                },
              ],
              count: 1,
            },
            unresolvedExceptions: { items: [exception], count: 1 },
            newAiInsights: { items: [aiInsight], count: 1 },
          })}
          isLoading={false}
          now={NOW}
          activeProductsCount={5}
        />
      </MemoryRouter>,
    );

    expect(
      screen.getByTestId(
        `home-attention-group-${AttentionGroupKey.SecurityCases}`,
      ),
    ).toHaveTextContent("Suspicious root login");
    expect(
      screen.getByTestId(
        `home-attention-group-${AttentionGroupKey.SecurityApprovals}`,
      ),
    ).toHaveTextContent("Block Compromised IP");
    expect(
      screen.getByTestId(
        `home-attention-group-${AttentionGroupKey.DataSecurityIssues}`,
      ),
    ).toHaveTextContent("Unencrypted PII bucket");
    expect(
      screen.getByTestId(
        `home-attention-group-${AttentionGroupKey.DataObservabilityIssues}`,
      ),
    ).toHaveTextContent("analytics.orders");
    expect(
      screen.getByTestId(
        `home-attention-group-${AttentionGroupKey.Exceptions}`,
      ),
    ).toHaveTextContent("TypeError");
    expect(
      screen.getByTestId(
        `home-attention-group-${AttentionGroupKey.AiInsights}`,
      ),
    ).toHaveTextContent("Checkout latency regression detected");
    expect(screen.getByTestId("home-attention-total")).toHaveTextContent(
      "6 open",
    );

    /*
     * #13131: the count has no time limit and no class lens, so View all
     * asks the Exceptions list for a window covering every one, of every
     * class - its default window and lens hid the older ones and the user
     * errors.
     */
    const exceptionsViewAll: string = linkOf(
      screen.getByTestId(
        `home-attention-group-${AttentionGroupKey.Exceptions}-view-all`,
      ),
    );
    expect(exceptionsViewAll.split("?")[0]).toBe(
      routeOf(PageMap.EXCEPTIONS_UNRESOLVED),
    );
    const exceptionsViewAllParams: URLSearchParams = new URLSearchParams(
      exceptionsViewAll.split("?")[1],
    );
    expect(exceptionsViewAllParams.get("range")).toBe("all");
    expect(exceptionsViewAllParams.get("class")).toBe("all");
  });
});
