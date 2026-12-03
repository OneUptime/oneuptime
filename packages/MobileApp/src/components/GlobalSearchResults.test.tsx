import React from "react";
import { StyleSheet } from "react-native";
import {
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/react-native";
import GlobalSearchResults, {
  SEARCH_SECTION_PREVIEW,
  describeSearchKinds,
  rankMatch,
} from "./GlobalSearchResults";
import { lightColors } from "../theme";
import type {
  AlertItem,
  IncidentItem,
  MonitorItem,
  ProjectAlertItem,
  ProjectIncidentItem,
  ProjectMonitorItem,
} from "../api/types";

type RenderedElement = ReturnType<typeof screen.getByTestId>;

interface ListState<T> {
  items: T[];
  isLoading: boolean;
  isError: boolean;
  refetch: jest.Mock;
}

function listState<T>(overrides: Partial<ListState<T>> = {}): ListState<T> {
  return {
    items: [],
    isLoading: false,
    isError: false,
    refetch: jest.fn(async () => {
      return undefined;
    }),
    ...overrides,
  };
}

const mockIncidents: { current: ListState<ProjectIncidentItem> } = {
  current: listState(),
};
const mockAlerts: { current: ListState<ProjectAlertItem> } = {
  current: listState(),
};
const mockMonitors: { current: ListState<ProjectMonitorItem> } = {
  current: listState(),
};
const mockUseIncidents: jest.Mock = jest.fn(() => {
  return mockIncidents.current;
});
const mockUseAlerts: jest.Mock = jest.fn(() => {
  return mockAlerts.current;
});
const mockUseMonitors: jest.Mock = jest.fn(() => {
  return mockMonitors.current;
});

jest.mock("../hooks/useAllProjectIncidents", () => {
  return {
    DEFAULT_LIST_FETCH_LIMIT: 100,
    useAllProjectIncidents: (...args: unknown[]) => {
      return mockUseIncidents(...args);
    },
  };
});
jest.mock("../hooks/useAllProjectAlerts", () => {
  return {
    useAllProjectAlerts: (...args: unknown[]) => {
      return mockUseAlerts(...args);
    },
  };
});
jest.mock("../hooks/useAllProjectMonitors", () => {
  return {
    useAllProjectMonitors: (...args: unknown[]) => {
      return mockUseMonitors(...args);
    },
  };
});

const RED: { r: number; g: number; b: number } = { r: 192, g: 38, b: 28 };

function incident(
  id: string,
  title: string,
  number: number,
  overrides: Partial<IncidentItem> = {},
): ProjectIncidentItem {
  return {
    projectId: "project-1",
    projectName: "Aurora Production",
    item: {
      _id: id,
      title,
      incidentNumber: number,
      incidentNumberWithPrefix: `INC-${number}`,
      description: "",
      declaredAt: "2026-12-02T10:00:00.000Z",
      createdAt: "2026-12-02T10:00:00.000Z",
      currentIncidentState: { _id: "s1", name: "Investigating", color: RED },
      incidentSeverity: { _id: "v1", name: "Critical", color: RED },
      monitors: [],
      ...overrides,
    } as unknown as IncidentItem,
  };
}

function alert(id: string, title: string, number: number): ProjectAlertItem {
  return {
    projectId: "project-1",
    projectName: "Aurora Production",
    item: {
      _id: id,
      title,
      alertNumber: number,
      alertNumberWithPrefix: `ALT-${number}`,
      description: "",
      createdAt: "2026-12-02T10:00:00.000Z",
      currentAlertState: { _id: "s1", name: "Acknowledged", color: RED },
      alertSeverity: { _id: "v1", name: "Warning", color: RED },
      monitor: { _id: "m1", name: "Payments worker" },
    } as unknown as AlertItem,
  };
}

function monitor(id: string, name: string): ProjectMonitorItem {
  return {
    projectId: "project-1",
    projectName: "Aurora Production",
    item: {
      _id: id,
      name,
      monitorType: "Website",
      firstMeasuredAt: "2026-11-01T00:00:00.000Z",
      createdAt: "2026-11-01T00:00:00.000Z",
      currentMonitorStatus: {
        _id: "ok",
        name: "Operational",
        color: { r: 8, g: 122, b: 74 },
        isOperationalState: true,
      },
    } as unknown as MonitorItem,
  };
}

const onOpenIncident: jest.Mock = jest.fn();
const onOpenAlert: jest.Mock = jest.fn();
const onOpenMonitor: jest.Mock = jest.fn();

async function search(
  query: string,
  products: { incidents?: boolean; alerts?: boolean; monitors?: boolean } = {},
): Promise<void> {
  await render(
    <GlobalSearchResults
      query={query}
      showIncidents={products.incidents ?? true}
      showAlerts={products.alerts ?? true}
      showMonitors={products.monitors ?? true}
      onOpenIncident={onOpenIncident}
      onOpenAlert={onOpenAlert}
      onOpenMonitor={onOpenMonitor}
    />,
  );
}

function headers(): string[] {
  return screen.getAllByRole("header").map((node: RenderedElement) => {
    return String(node.props["children"]);
  });
}

beforeEach(() => {
  jest.clearAllMocks();
  mockIncidents.current = listState({
    items: [
      incident("i1", "Checkout API latency above threshold", 1042),
      incident("i2", "Database CPU usage above 80%", 1041),
    ],
  });
  mockAlerts.current = listState({
    items: [alert("a1", "Checkout error rate above 2%", 208)],
  });
  mockMonitors.current = listState({
    items: [monitor("m1", "Checkout API"), monitor("m2", "Legacy webhook")],
  });
});

describe("What a search finds", () => {
  test("incidents, alerts and monitors that match, each kind under its own heading", async () => {
    await search("checkout");

    expect(headers()).toEqual(["Incidents", "Alerts", "Monitors"]);
    expect(
      within(screen.getByTestId("global-search-incidents")).getByText(
        "Checkout API latency above threshold",
      ),
    ).toBeTruthy();
    expect(
      within(screen.getByTestId("global-search-incidents")).queryByText(
        "Database CPU usage above 80%",
      ),
    ).toBeNull();
    expect(
      within(screen.getByTestId("global-search-alerts")).getByText(
        "Checkout error rate above 2%",
      ),
    ).toBeTruthy();
    expect(
      within(screen.getByTestId("global-search-monitors")).getByText(
        "Checkout API",
      ),
    ).toBeTruthy();
    expect(screen.queryByText("Legacy webhook")).toBeNull();
  });

  test("a row says what the record is and how it stands, in the Inbox's words", async () => {
    await search("checkout");

    expect(
      screen.getByText(/^INC-1042 · Critical · Investigating/),
    ).toBeTruthy();
    expect(screen.getByText(/^ALT-208 · Warning · Acknowledged/)).toBeTruthy();
    expect(screen.getByText("Operational · Website")).toBeTruthy();
  });

  test("a kind with no matches leaves no empty heading behind", async () => {
    await search("database");

    expect(headers()).toEqual(["Incidents"]);
    expect(screen.queryByTestId("global-search-alerts")).toBeNull();
    expect(screen.queryByTestId("global-search-monitors")).toBeNull();
    expect(screen.queryByTestId("global-search-empty")).toBeNull();
  });

  test("a reference typed in full comes first, ahead of newer records that only mention it", async () => {
    mockIncidents.current = listState({
      items: [
        incident("newer", "Order 10421 stuck in checkout", 1050),
        incident("exact", "Database CPU usage above 80%", 1042),
      ],
    });

    await search("1042");

    const rows: string[] = within(screen.getByTestId("global-search-incidents"))
      .getAllByTestId(/^global-search-result-incident-[a-z]+$/)
      .map((row: RenderedElement) => {
        return String(row.props.testID);
      });
    expect(rows).toEqual([
      "global-search-result-incident-exact",
      "global-search-result-incident-newer",
    ]);
  });

  test("references count as typed in full with or without their prefix", () => {
    expect(rankMatch("INC-7", ["INC-7", 7], "Anything")).toBe(0);
    expect(rankMatch("#7", ["INC-7", 7], "Anything")).toBe(0);
    expect(rankMatch("7", ["INC-7", 7], "Anything")).toBe(0);
    expect(rankMatch("any", ["INC-7", 7], "Anything")).toBe(1);
    expect(rankMatch("thing", ["INC-7", 7], "Anything")).toBe(2);
  });

  test("a long list shows its first few, and the rest on request", async () => {
    mockIncidents.current = listState({
      items: Array.from(
        { length: SEARCH_SECTION_PREVIEW + 3 },
        (_unused: unknown, index: number) => {
          return incident(
            `i${index}`,
            `Checkout outage ${index}`,
            2000 + index,
          );
        },
      ),
    });

    await search("checkout outage");

    const section: RenderedElement = screen.getByTestId(
      "global-search-incidents",
    );
    expect(
      within(section).getAllByTestId(/^global-search-result-incident-i\d+$/),
    ).toHaveLength(SEARCH_SECTION_PREVIEW);
    expect(
      within(section).getByText(
        `Show all ${SEARCH_SECTION_PREVIEW + 3} incidents`,
      ),
    ).toBeTruthy();

    await fireEvent.press(
      screen.getByTestId("global-search-incidents-show-all"),
    );

    expect(
      within(section).getAllByTestId(/^global-search-result-incident-i\d+$/),
    ).toHaveLength(SEARCH_SECTION_PREVIEW + 3);
    expect(screen.queryByTestId("global-search-incidents-show-all")).toBeNull();
  });

  test("the dot beside a result is the record's severity colour", async () => {
    await search("checkout");

    const dot: RenderedElement = screen.getByTestId(
      "global-search-result-incident-i1-dot",
    );
    expect(StyleSheet.flatten(dot.props.style).backgroundColor).toBe("#c0261c");
  });
});

describe("Opening a result", () => {
  test("each result opens its own record, in its own project", async () => {
    await search("checkout");

    await fireEvent.press(
      screen.getByTestId("global-search-result-incident-i1"),
    );
    await fireEvent.press(screen.getByTestId("global-search-result-alert-a1"));
    await fireEvent.press(
      screen.getByTestId("global-search-result-monitor-m1"),
    );

    expect(onOpenIncident).toHaveBeenCalledWith("i1", "project-1");
    expect(onOpenAlert).toHaveBeenCalledWith("a1", "project-1");
    expect(onOpenMonitor).toHaveBeenCalledWith("m1", "project-1");
  });

  test("a screen reader hears the kind, the reference and the title together", async () => {
    await search("checkout");

    expect(
      screen.getByLabelText(
        /^Incident INC-1042: Checkout API latency above threshold\. Critical, Investigating/,
      ),
    ).toBeTruthy();
    expect(
      screen.getByLabelText(
        "Monitor Checkout API. Status: Operational. Opens the monitor.",
      ),
    ).toBeTruthy();
  });
});

describe("Loading, failures and nothing found", () => {
  test("nothing anywhere: says so once every kind has answered, and how far the search reaches", async () => {
    await search("zebra");

    expect(screen.getByTestId("global-search-empty")).toBeTruthy();
    expect(screen.getByText("No matches")).toBeTruthy();
    expect(screen.getByTestId("global-search-scope")).toHaveTextContent(
      "Search covers the 100 most recent incidents, alerts and monitors in this project.",
    );
  });

  test("while a kind is still loading it says so, and nothing is called empty yet", async () => {
    mockAlerts.current = listState({ isLoading: true });

    await search("zebra");

    expect(screen.getByTestId("global-search-alerts-loading")).toBeTruthy();
    expect(screen.getByText("Searching alerts…")).toBeTruthy();
    expect(screen.queryByTestId("global-search-empty")).toBeNull();
  });

  test("a kind that failed to load offers a retry and leaves the others' results in place", async () => {
    const refetch: jest.Mock = jest.fn(async () => {
      return undefined;
    });
    mockIncidents.current = listState({ isError: true, refetch });

    await search("checkout");

    expect(screen.getByText("Could not search incidents")).toBeTruthy();
    expect(screen.getByText("Checkout error rate above 2%")).toBeTruthy();

    await fireEvent.press(screen.getByTestId("global-search-incidents-error"));

    expect(refetch).toHaveBeenCalledTimes(1);
    expect(screen.queryByTestId("global-search-empty")).toBeNull();
  });
});

describe("Only what the server offers", () => {
  test("a product switched off on the server is neither searched nor named", async () => {
    await search("checkout", { monitors: false });

    expect(mockUseMonitors).not.toHaveBeenCalled();
    expect(screen.queryByTestId("global-search-monitors")).toBeNull();
    expect(screen.getByTestId("global-search-scope")).toHaveTextContent(
      "Search covers the 100 most recent incidents and alerts in this project.",
    );
  });

  test("the kinds read as a sentence", () => {
    expect(describeSearchKinds(["incidents"])).toBe("incidents");
    expect(describeSearchKinds(["incidents", "monitors"])).toBe(
      "incidents and monitors",
    );
    expect(describeSearchKinds(["incidents", "alerts", "monitors"])).toBe(
      "incidents, alerts and monitors",
    );
  });
});

test("rows sit on the card surface of a grouped list", async () => {
  await search("checkout");

  const row: RenderedElement = screen.getByTestId(
    "global-search-result-incident-i1",
  );
  expect(row).toBeTruthy();
  expect(screen.getByText("Checkout API latency above threshold")).toHaveStyle({
    color: lightColors.textPrimary,
  });
});
