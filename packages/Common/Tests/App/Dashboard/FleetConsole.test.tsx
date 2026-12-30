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
import * as React from "react";
import { MemoryRouter } from "react-router-dom";
import { AgentKind } from "../../../../App/FeatureSet/Dashboard/src/Components/AgentVersion/AgentKind";
import FleetConsoleView, {
  FLEET_AUTO_REFRESH_INTERVAL_MS,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Fleet/FleetConsoleView";
import * as FleetDataLoader from "../../../../App/FeatureSet/Dashboard/src/Components/Fleet/FleetDataLoader";
import { FleetLoadResult } from "../../../../App/FeatureSet/Dashboard/src/Components/Fleet/FleetDataLoader";
import {
  FLEET_CONSOLE_COPY,
  FleetConnectionStatus,
  FleetItem,
  FleetKind,
  sortFleetItems,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Fleet/FleetTypes";
import ProjectProductsStore, {
  ProjectProductsState,
} from "../../../../App/FeatureSet/Dashboard/src/Utils/ProjectProducts/ProjectProductsStore";
import Probe from "../../../Models/DatabaseModels/Probe";
import Route from "../../../Types/API/Route";
import ObjectID from "../../../Types/ObjectID";
import ProductKey from "../../../Types/Product/ProductKey";
import { getEmptyProjectProductsAnswer } from "../../../Types/Product/ProjectProductsAnswer";
import { ServerProductOffReason } from "../../../Types/Product/ServerProductOffReason";
import Navigation from "../../../UI/Utils/Navigation";
import ProjectUtil from "../../../UI/Utils/Project";
import {
  advance,
  resetTabVisibility,
  setTabVisibility,
  tickOnTheInterval,
} from "./SlowLoadHarness";
import { Deferred, deferred, flush } from "./TimeRangeZoomPageHarness";

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/AgentVersion/AgentUpgradeModal",
  () => {
    return {
      __esModule: true,
      default: (props: {
        kind: AgentKind;
        currentVersion: string;
        latestVersion: string;
        onClose: () => void;
      }) => {
        return (
          <div
            data-testid="mock-agent-upgrade-modal"
            data-kind={props.kind}
            data-current={props.currentVersion}
            data-latest={props.latestVersion}
          >
            <button type="button" onClick={props.onClose}>
              Close upgrade
            </button>
          </div>
        );
      },
    };
  },
);

/*
 * INVENTORY > FLEET, THE PAGE (#11670, #11262): the whole fleet a page at a
 * time, what needs someone first, the counts over all of it, what is shown
 * kept in the address, one thing to do about a row that needs something, and
 * what an empty list means.
 */

const PROJECT_ID: string = "11670000-0000-4000-8000-000000000003";
const FLEET_PATH: string = `/dashboard/${PROJECT_ID}/inventory/fleet`;

let mockProductsState: ProjectProductsState;
let productsListener: (() => void) | null = null;

function productsOff(products: Array<ProductKey>): ProjectProductsState {
  return {
    isFresh: true,
    error: null,
    answer: {
      ...getEmptyProjectProductsAnswer(),
      offOnServer: Object.fromEntries(
        products.map((product: ProductKey) => {
          return [product, ServerProductOffReason.SwitchedOff];
        }),
      ),
      usage: {},
      hidden: [],
    },
  };
}

function agent(
  name: string,
  status: FleetConnectionStatus,
  more: Partial<FleetItem> = {},
): FleetItem {
  const kind: FleetKind = more.kind || FleetKind.DockerAgent;
  return {
    id: `${kind}:${name}`,
    name: name,
    kind: kind,
    status: status,
    isOutdated: false,
    lastSeenAt: new Date("2026-11-29T12:00:00.000Z"),
    resourceRoute: new Route(`/dashboard/${PROJECT_ID}/docker/${name}`),
    ...more,
  };
}

function oldProbe(): Probe {
  const probe: Probe = new Probe();
  probe._id = "11670000-0000-4000-8000-000000000501";
  probe.name = "us-east";
  probe.isGlobalProbe = false;
  probe.reportedVersion = "17.0.0";
  probe.lastAlive = new Date("2026-11-29T12:00:00.000Z");
  return probe;
}

// One of each: failing, down, old and connected.
function smallFleet(): Array<FleetItem> {
  return [
    agent("prod-web-01", FleetConnectionStatus.Connected, {
      kind: FleetKind.HostCollector,
      version: "0.140.0",
      agentKind: AgentKind.HostCollector,
      isOutdated: true,
      latestVersion: "0.167.0",
    }),
    agent("prod-eks", FleetConnectionStatus.Connected, {
      kind: FleetKind.KubernetesAgent,
      version: "19.0.0",
      agentKind: AgentKind.KubernetesAgent,
    }),
    agent("eu-west", FleetConnectionStatus.Disconnected, {
      kind: FleetKind.Probe,
      setupGuideRoute: new Route(
        `/dashboard/${PROJECT_ID}/monitors/settings/probes`,
      ),
    }),
    agent("aws-production", FleetConnectionStatus.Error, {
      kind: FleetKind.CloudConnection,
      statusDetail: "AccessDenied: sts:AssumeRole failed",
      resourceRoute: new Route(`/dashboard/${PROJECT_ID}/cloud/connect`),
    }),
  ];
}

// Sixty Docker agents, "edge-01" to "edge-60": every tenth one is down.
function largeFleet(): Array<FleetItem> {
  return Array.from({ length: 60 }, (_: unknown, index: number): FleetItem => {
    const number: number = index + 1;
    return agent(
      `edge-${number.toString().padStart(2, "0")}`,
      number % 10 === 0
        ? FleetConnectionStatus.Disconnected
        : FleetConnectionStatus.Connected,
    );
  });
}

function answer(
  items: Array<FleetItem>,
  failed: Array<string> = [],
  error: string | null = null,
): FleetLoadResult {
  return { items: sortFleetItems(items), failed: failed, error: error };
}

function readsAnswer(result: FleetLoadResult): ReturnType<typeof jest.spyOn> {
  return jest
    .spyOn(FleetDataLoader, "loadProjectFleet")
    .mockResolvedValue(result);
}

async function openFleet(query: string = ""): Promise<void> {
  window.history.pushState({}, "", `${FLEET_PATH}${query}`);
  render(
    <MemoryRouter initialEntries={[FLEET_PATH]}>
      <FleetConsoleView />
    </MemoryRouter>,
  );
  await flush();
  expect(FleetDataLoader.loadProjectFleet).toHaveBeenCalled();
}

// The rows on the page, by their agents' names.
function rowNames(): Array<string> {
  return Array.from(
    document.querySelectorAll('[data-testid^="fleet-row-"]'),
  ).map((row: Element): string => {
    return row.querySelector("a")?.textContent || "";
  });
}

function row(id: string): HTMLElement {
  return screen.getByTestId(`fleet-row-${id}`);
}

function choice(show: string): HTMLElement {
  return screen.getByTestId(`fleet-show-${show}`);
}

function openMenu(): void {
  fireEvent.click(
    within(screen.getByTestId("fleet-more")).queryByRole("button") ||
      screen.getByTestId("fleet-more"),
  );
}

function search(text: string): void {
  if (!screen.queryByTestId("fleet-search-input")) {
    fireEvent.click(
      within(screen.getByTestId("fleet-search-slot")).getByRole("button"),
    );
  }
  fireEvent.change(screen.getByTestId("fleet-search-input"), {
    target: { value: text },
  });
}

beforeEach(() => {
  mockProductsState = productsOff([]);
  productsListener = null;

  jest
    .spyOn(ProjectUtil, "getCurrentProjectId")
    .mockReturnValue(new ObjectID(PROJECT_ID));
  jest.spyOn(Navigation, "navigate").mockImplementation(() => {
    // no-op
  });
  jest.spyOn(ProjectProductsStore, "getState").mockImplementation(() => {
    return mockProductsState;
  });
  jest
    .spyOn(ProjectProductsStore, "subscribe")
    .mockImplementation((listener: () => void) => {
      productsListener = listener;
      return () => {
        // no-op
      };
    });
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
  window.history.pushState({}, "", "/");
});

describe("the list", () => {
  test("has what needs someone first, how many there are of each, and leads to each agent's own page", async () => {
    readsAnswer(answer(smallFleet()));
    await openFleet();

    expect(rowNames()).toEqual([
      "aws-production",
      "eu-west",
      "prod-web-01",
      "prod-eks",
    ]);
    expect(choice("all")).toHaveTextContent(/^All4$/);
    expect(choice("needs-attention")).toHaveTextContent(/^Needs Attention2$/);
    expect(choice("update-available")).toHaveTextContent(/^Update Available1$/);
    expect(choice("connected")).toHaveTextContent(/^Connected2$/);
    // Nothing is paused: no choice for it.
    expect(screen.queryByTestId("fleet-show-paused")).toBeNull();

    // What it is, how it is and why, on its row.
    const failing: HTMLElement = row("cloud-connection:aws-production");
    expect(failing).toHaveTextContent("Cloud Connection");
    expect(failing).toHaveTextContent("Error");
    // The other side's own words: laid out, and cut, the way they are read.
    const said: HTMLElement = screen.getByTestId(
      "fleet-status-detail-cloud-connection:aws-production",
    );
    expect(said).toHaveTextContent("AccessDenied: sts:AssumeRole failed");
    expect(said).toHaveAttribute("dir", "auto");
    expect(
      screen.getByTestId("fleet-resource-link-cloud-connection:aws-production"),
    ).toHaveAttribute("href", `/dashboard/${PROJECT_ID}/cloud/connect`);
  });

  test("says how long ago each was last seen, or that it never was", async () => {
    const seen: Date = new Date(Date.now() - 3 * 60 * 60 * 1000);
    readsAnswer(
      answer([
        agent("edge-1", FleetConnectionStatus.Connected, { lastSeenAt: seen }),
        agent("edge-2", FleetConnectionStatus.Connected, { lastSeenAt: null }),
      ]),
    );
    await openFleet();

    const lastSeen: (id: string) => HTMLElement = (id: string): HTMLElement => {
      return within(row(id)).getByTestId("relative-time-cell");
    };

    expect(lastSeen("docker-agent:edge-1").textContent).toMatch(
      /^3\s+hours\s+ago$/,
    );
    expect(lastSeen("docker-agent:edge-1").getAttribute("title")).toContain(
      seen.getFullYear().toString(),
    );
    expect(lastSeen("docker-agent:edge-2")).toHaveTextContent("Never");
  });

  test("offers one thing to do about a row that needs something, and nothing about one that is fine", async () => {
    readsAnswer(answer(smallFleet()));
    await openFleet();

    const actionsOf: (id: string) => Array<string> = (
      id: string,
    ): Array<string> => {
      return within(row(id))
        .queryAllByRole("button")
        .map((button: HTMLElement): string => {
          return button.textContent || "";
        })
        .filter((text: string): boolean => {
          return text === "Troubleshoot" || text === "Upgrade";
        });
    };

    expect(actionsOf("cloud-connection:aws-production")).toEqual([
      "Troubleshoot",
    ]);
    expect(actionsOf("probe:eu-west")).toEqual(["Troubleshoot"]);
    expect(actionsOf("host-collector:prod-web-01")).toEqual(["Upgrade"]);
    expect(actionsOf("kubernetes-agent:prod-eks")).toEqual([]);
  });

  test("a row that is down and old has the one button too, without a menu for the upgrade its dialog leads to", async () => {
    readsAnswer(
      answer([
        agent("edge-node-02", FleetConnectionStatus.Disconnected, {
          kind: FleetKind.HostCollector,
          version: "0.140.0",
          agentKind: AgentKind.HostCollector,
          isOutdated: true,
          latestVersion: "0.167.0",
        }),
      ]),
    );
    await openFleet();

    // The version is a button of its own, and opens the upgrade as well.
    const actions: HTMLElement = within(
      row("host-collector:edge-node-02"),
    ).getByTestId("row-actions");
    expect(
      within(actions)
        .getAllByRole("button")
        .map((button: HTMLElement): string | null => {
          return button.textContent || button.getAttribute("aria-label");
        }),
    ).toEqual(["Troubleshoot"]);
  });

  test("draws a page of sixty at a time, and counts all sixty", async () => {
    readsAnswer(answer(largeFleet()));
    await openFleet();

    expect(rowNames()).toHaveLength(25);
    // The six that are down, wherever they were in the fleet, come first.
    expect(rowNames().slice(0, 7)).toEqual([
      "edge-10",
      "edge-20",
      "edge-30",
      "edge-40",
      "edge-50",
      "edge-60",
      "edge-01",
    ]);
    expect(choice("all")).toHaveTextContent("60");
    expect(choice("needs-attention")).toHaveTextContent("6");
    expect(screen.getByText(/Showing 1-25 of 60/)).toBeInTheDocument();

    fireEvent.click(screen.getByTestId("pagination-next-button"));
    expect(rowNames()).toHaveLength(25);
    expect(rowNames()[0]).toBe("edge-22");
    expect(window.location.search).toBe("?page=2");

    // Another choice starts at its first page.
    fireEvent.click(choice("needs-attention"));
    expect(rowNames()).toHaveLength(6);
    expect(window.location.search).toBe("?show=needs-attention");
  });

  test("sorts by a column, the first time a sensible way round", async () => {
    readsAnswer(answer(smallFleet()));
    await openFleet();

    const header: (title: string) => HTMLElement = (
      title: string,
    ): HTMLElement => {
      return screen.getByRole("button", { name: new RegExp(`^${title}`) });
    };

    fireEvent.click(header("Name"));
    expect(rowNames()).toEqual([
      "aws-production",
      "eu-west",
      "prod-eks",
      "prod-web-01",
    ]);
    expect(window.location.search).toBe("?sort=name");
    fireEvent.click(header("Name"));
    expect(rowNames()[0]).toBe("prod-web-01");
    expect(window.location.search).toBe("?sort=name&order=desc");
  });
});

describe("what is shown, and the address", () => {
  test("a link opens the same view", async () => {
    readsAnswer(answer([...largeFleet(), ...smallFleet()]));
    await openFleet("?show=needs-attention&type=docker-agent&search=edge-3");

    expect(rowNames()).toEqual(["edge-30"]);
    expect(choice("needs-attention")).toHaveAttribute("aria-checked", "true");
    expect(screen.getByTestId("fleet-search-input")).toHaveValue("edge-3");
    expect(screen.getAllByTestId("dropdown-value-label")[0]).toHaveTextContent(
      "Docker Agent",
    );
    // The counts are of what the type and the search leave.
    expect(choice("all")).toHaveTextContent("10");
    expect(window.location.search).toBe(
      "?show=needs-attention&type=docker-agent&search=edge-3",
    );
  });

  test("a search and a type narrow the list, and the address keeps them", async () => {
    readsAnswer(answer([...largeFleet(), ...smallFleet()]));
    await openFleet();

    search("prod");
    expect(rowNames()).toEqual(["aws-production", "prod-web-01", "prod-eks"]);
    expect(window.location.search).toBe("?search=prod");

    fireEvent.keyDown(screen.getByRole("combobox", { name: "Type" }), {
      key: "ArrowDown",
      code: "ArrowDown",
    });
    // Only the kinds there are.
    const options: Array<string> = screen
      .getAllByRole("option")
      .map((option: HTMLElement): string => {
        return option.textContent || "";
      });
    expect(options).toEqual([
      "Cloud Connection",
      "Custom Probe",
      "Docker Agent",
      "Host Collector",
      "Kubernetes Agent",
    ]);
    fireEvent.click(screen.getByRole("option", { name: "Host Collector" }));

    expect(rowNames()).toEqual(["prod-web-01"]);
    expect(window.location.search).toBe("?search=prod&type=host-collector");
  });

  test("a page there is not is the last one there is", async () => {
    readsAnswer(answer(largeFleet()));
    await openFleet("?page=9");

    expect(rowNames()).toHaveLength(10);
    expect(screen.getByText(/Showing 51-60 of 60/)).toBeInTheDocument();
  });
});

describe("a list without rows", () => {
  test("nothing connected yet: says what goes here, with one button to connect something", async () => {
    readsAnswer(answer([]));
    await openFleet();

    const empty: HTMLElement = screen.getByTestId("fleet-empty-state");
    expect(empty).toHaveTextContent(FLEET_CONSOLE_COPY.emptyTitle);
    expect(
      screen.getAllByRole("button", { name: FLEET_CONSOLE_COPY.connectButton }),
    ).toHaveLength(1);
    // Nothing to search or choose from.
    expect(screen.queryByTestId("fleet-search-slot")).toBeNull();
    expect(screen.queryByTestId("fleet-show-all")).toBeNull();

    fireEvent.click(screen.getByTestId("fleet-empty-connect-button"));
    expect(Navigation.navigate).toHaveBeenCalledTimes(1);
  });

  test("nothing is down, nothing is old: good news, not a failed search", async () => {
    readsAnswer(
      answer([
        agent("edge-1", FleetConnectionStatus.Connected),
        agent("edge-2", FleetConnectionStatus.Connected),
      ]),
    );
    await openFleet("?show=needs-attention");
    expect(screen.getByTestId("fleet-all-clear")).toHaveTextContent(
      FLEET_CONSOLE_COPY.allClearTitle,
    );

    fireEvent.click(choice("update-available"));
    expect(screen.getByTestId("fleet-all-up-to-date")).toHaveTextContent(
      FLEET_CONSOLE_COPY.allUpToDateTitle,
    );
  });

  test("no match: says so, and one click shows everything again in the order it was", async () => {
    readsAnswer(answer(smallFleet()));
    await openFleet("?show=needs-attention&search=nowhere&sort=name");

    const nothing: HTMLElement = screen.getByTestId("fleet-filtered-empty");
    expect(nothing).toHaveTextContent(FLEET_CONSOLE_COPY.filteredEmptyTitle);
    fireEvent.click(within(nothing).getByRole("button"));

    expect(rowNames()).toHaveLength(4);
    expect(window.location.search).toBe("?sort=name");
  });
});

describe("what could not be loaded", () => {
  test("is named above the rest", async () => {
    readsAnswer(answer(smallFleet(), ["Hosts", "Runners"]));
    await openFleet();

    expect(screen.getByTestId("fleet-load-error")).toHaveTextContent(
      "Could not be loaded, so they are missing here: Hosts, Runners. Refresh to try again.",
    );
    expect(rowNames()).toHaveLength(4);
  });

  test("when nothing could be, the list says it, never that there is nothing", async () => {
    const reads: ReturnType<typeof jest.spyOn> = readsAnswer(
      answer([], ["Hosts", "Runners"], "The clocks differ."),
    );
    await openFleet();

    // Why, as any list says it, and not each kind that is missing.
    expect(screen.queryByTestId("fleet-empty-state")).toBeNull();
    expect(screen.getByText("The clocks differ.")).toBeInTheDocument();
    expect(screen.queryByText(/missing here/)).toBeNull();

    // Another try, from the list itself.
    reads.mockResolvedValue(answer(smallFleet()));
    fireEvent.click(screen.getByRole("button", { name: /Refresh|Try again/ }));
    await waitFor(() => {
      expect(rowNames()).toHaveLength(4);
    });
    expect(screen.queryByTestId("fleet-load-error")).toBeNull();
  });

  test("a refresh that gets nothing keeps the list, and says why", async () => {
    const reads: ReturnType<typeof jest.spyOn> = readsAnswer(
      answer(smallFleet()),
    );
    await openFleet();

    reads.mockResolvedValue(answer([], ["Hosts"], "The clocks differ."));
    openMenu();
    fireEvent.click(screen.getByTestId("fleet-refresh-button"));
    await waitFor(() => {
      expect(screen.getByTestId("fleet-load-error")).toHaveTextContent(
        "The clocks differ.",
      );
    });
    expect(rowNames()).toHaveLength(4);
  });

  test("when the only kind with records could not be, it is named", async () => {
    readsAnswer(answer([], ["Hosts"]));
    await openFleet();

    expect(screen.queryByTestId("fleet-empty-state")).toBeNull();
    expect(
      screen.getByText(/Could not be loaded, so they are missing here: Hosts/),
    ).toBeInTheDocument();
  });
});

describe("the header's menu", () => {
  test("leads to the probes and Runners of the project, unless their product is off", async () => {
    readsAnswer(answer(smallFleet()));
    await openFleet();
    openMenu();

    fireEvent.click(screen.getByText(FLEET_CONSOLE_COPY.manageProbes));
    expect(
      (Navigation.navigate as jest.Mock).mock.calls[0]!.toString(),
    ).toContain(`/dashboard/${PROJECT_ID}/monitors/settings/probes`);
    cleanup();

    mockProductsState = productsOff([ProductKey.Monitors, ProductKey.Runbooks]);
    await openFleet();
    openMenu();
    expect(screen.getByTestId("fleet-refresh-button")).toBeInTheDocument();
    expect(screen.queryByText(FLEET_CONSOLE_COPY.manageProbes)).toBeNull();
    expect(screen.queryByText(FLEET_CONSOLE_COPY.manageRunners)).toBeNull();
  });

  test("Refresh reads the fleet again and leaves the list up; a page that is gone gives way to the last", async () => {
    const reads: ReturnType<typeof jest.spyOn> = readsAnswer(
      answer(largeFleet()),
    );
    await openFleet("?page=3");
    expect(rowNames()).toHaveLength(10);

    const again: Deferred<FleetLoadResult> = deferred<FleetLoadResult>();
    reads.mockImplementation((): Promise<FleetLoadResult> => {
      return again.promise;
    });
    openMenu();
    fireEvent.click(screen.getByTestId("fleet-refresh-button"));
    expect(reads).toHaveBeenCalledTimes(2);
    expect(rowNames()).toHaveLength(10);

    await act(async () => {
      again.resolve(answer(largeFleet().slice(0, 30)));
    });
    expect(choice("all")).toHaveTextContent("30");
    expect(rowNames()).toHaveLength(5);
  });
});

describe("the read that counts is the newest one", () => {
  test("an older answer that lands late does not take its place", async () => {
    const first: Deferred<FleetLoadResult> = deferred<FleetLoadResult>();
    const second: Deferred<FleetLoadResult> = deferred<FleetLoadResult>();
    const reads: ReturnType<typeof jest.spyOn> = jest
      .spyOn(FleetDataLoader, "loadProjectFleet")
      .mockImplementationOnce((): Promise<FleetLoadResult> => {
        return first.promise;
      })
      .mockImplementationOnce((): Promise<FleetLoadResult> => {
        return second.promise;
      });
    await openFleet();

    // Which products are off arrives after the page began to read.
    mockProductsState = productsOff([ProductKey.Cloud]);
    await act(async () => {
      productsListener!();
    });
    expect(reads).toHaveBeenCalledTimes(2);

    await act(async () => {
      second.resolve(answer(smallFleet().slice(0, 2)));
    });
    expect(rowNames()).toEqual(["prod-web-01", "prod-eks"]);
    await act(async () => {
      first.resolve(answer(smallFleet()));
    });
    expect(rowNames()).toEqual(["prod-web-01", "prod-eks"]);
  });
});

describe("what a row's button opens", () => {
  function clickAction(id: string, title: string): void {
    fireEvent.click(within(row(id)).getByRole("button", { name: title }));
  }

  test("Upgrade: the agent's own commands", async () => {
    readsAnswer(answer(smallFleet()));
    await openFleet();

    clickAction("host-collector:prod-web-01", "Upgrade");
    const upgrade: HTMLElement = screen.getByTestId("mock-agent-upgrade-modal");
    expect(upgrade).toHaveAttribute("data-kind", AgentKind.HostCollector);
    expect(upgrade).toHaveAttribute("data-current", "0.140.0");
    expect(upgrade).toHaveAttribute("data-latest", "0.167.0");
    fireEvent.click(screen.getByText("Close upgrade"));
    expect(screen.queryByTestId("mock-agent-upgrade-modal")).toBeNull();
  });

  test("Upgrade on a probe: how to update it, there", async () => {
    readsAnswer(
      answer([
        agent("us-east", FleetConnectionStatus.Connected, {
          kind: FleetKind.Probe,
          probeRecord: oldProbe(),
          version: "17.0.0",
          isOutdated: true,
        }),
      ]),
    );
    await openFleet();

    clickAction("probe:us-east", "Upgrade");
    expect(
      await screen.findByTestId("fleet-probe-upgrade-panel"),
    ).toBeInTheDocument();
    expect(screen.getByText(/How to update this probe/)).toBeInTheDocument();
  });

  test("Troubleshoot: what it said last, and what to check", async () => {
    readsAnswer(answer(smallFleet()));
    await openFleet();

    clickAction("cloud-connection:aws-production", "Troubleshoot");
    const dialog: HTMLElement = screen.getByTestId("fleet-troubleshoot-dialog");
    expect(
      within(within(dialog).getByTestId("fleet-troubleshoot-error")).getByText(
        "AccessDenied: sts:AssumeRole failed",
      ),
    ).toHaveAttribute("dir", "auto");
    expect(within(dialog).getAllByRole("listitem")).toHaveLength(3);
    // It has no agent to upgrade.
    expect(within(dialog).queryByTestId("fleet-modal-mode-tabs")).toBeNull();
  });

  test("one that is down and old: what is wrong first, its upgrade one click away", async () => {
    readsAnswer(
      answer([
        agent("edge-node-01", FleetConnectionStatus.Error, {
          kind: FleetKind.HostCollector,
          statusDetail: "TLS handshake timeout to ingest endpoint",
          version: "0.140.0",
          agentKind: AgentKind.HostCollector,
          isOutdated: true,
          latestVersion: "0.167.0",
        }),
      ]),
    );
    await openFleet();

    clickAction("host-collector:edge-node-01", "Troubleshoot");
    const dialog: HTMLElement = screen.getByTestId("fleet-troubleshoot-dialog");
    expect(
      within(dialog).getByTestId("fleet-troubleshoot-error"),
    ).toHaveTextContent("TLS handshake timeout to ingest endpoint");
    fireEvent.click(within(dialog).getByTestId("fleet-modal-tab-upgrade"));
    expect(
      await screen.findByTestId("mock-agent-upgrade-modal"),
    ).toBeInTheDocument();
  });
});

/*
 * #12692: Auto-refresh reads the whole fleet - every agent, probe and
 * connection the project has - again every 30 seconds only while the tab
 * is shown. It ran on a setInterval of its own that skipped hidden ticks by
 * hand, and started a read on every tick, one still running or not.
 */
describe("FleetConsoleView auto-refresh while the tab is hidden", () => {
  const MINUTE_MS: number = 60 * 1000;

  function fleetAnswer(): FleetLoadResult {
    return answer(smallFleet());
  }

  // Draws the console and turns Auto-refresh on; returns the fleet reads.
  async function drawWithAutoRefresh(): Promise<ReturnType<typeof jest.spyOn>> {
    const reads: ReturnType<typeof jest.spyOn> = readsAnswer(fleetAnswer());
    await openFleet();

    openMenu();
    const toggle: HTMLElement = screen.getByTestId("fleet-auto-refresh-toggle");
    expect(toggle).toHaveAttribute("aria-checked", "false");
    fireEvent.click(toggle);

    return reads;
  }

  beforeEach(() => {
    jest.useFakeTimers();
    tickOnTheInterval();
  });

  afterEach(() => {
    jest.useRealTimers();
    resetTabVisibility();
  });

  test("hidden for an hour it reads nothing; shown again, once at once, and again a whole 30 seconds later", async () => {
    const reads: ReturnType<typeof jest.spyOn> = await drawWithAutoRefresh();
    expect(reads).toHaveBeenCalledTimes(1);

    // Hidden 10 seconds into the interval, for an hour.
    await advance(10 * 1000);
    await setTabVisibility("hidden");
    await advance(60 * MINUTE_MS);
    expect(reads).toHaveBeenCalledTimes(1);

    await setTabVisibility("visible");
    expect(reads).toHaveBeenCalledTimes(2);

    // The next read is a whole interval after that one, not sooner.
    await advance(FLEET_AUTO_REFRESH_INTERVAL_MS - 1_000);
    expect(reads).toHaveBeenCalledTimes(2);
    await advance(1_000);
    expect(reads).toHaveBeenCalledTimes(3);

    // The reads were quiet: the list stayed up through them.
    expect(rowNames()).toHaveLength(4);
  });

  test("a read that outlasts the 30 seconds is left to land: no read starts on top of it", async () => {
    const reads: ReturnType<typeof jest.spyOn> = await drawWithAutoRefresh();

    const held: Deferred<FleetLoadResult> = deferred<FleetLoadResult>();
    reads.mockImplementation((): Promise<FleetLoadResult> => {
      return held.promise;
    });

    await advance(FLEET_AUTO_REFRESH_INTERVAL_MS);
    expect(reads).toHaveBeenCalledTimes(2);

    // Two minutes go by while it runs: not a read among them.
    await advance(2 * MINUTE_MS);
    expect(reads).toHaveBeenCalledTimes(2);

    reads.mockResolvedValue(fleetAnswer());
    await act(async () => {
      held.resolve(fleetAnswer());
    });

    // The next 30 seconds read once more, not the four it skipped.
    await advance(FLEET_AUTO_REFRESH_INTERVAL_MS);
    expect(reads).toHaveBeenCalledTimes(3);
  });

  test("with Auto-refresh off nothing is read on a timer", async () => {
    const reads: ReturnType<typeof jest.spyOn> = readsAnswer(fleetAnswer());
    await openFleet();

    await advance(60 * MINUTE_MS);
    expect(reads).toHaveBeenCalledTimes(1);
  });
});
