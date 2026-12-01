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
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import * as React from "react";
import { MemoryRouter } from "react-router-dom";
import { AgentKind } from "../../../../App/FeatureSet/Dashboard/src/Components/AgentVersion/AgentKind";
import FleetConsoleView from "../../../../App/FeatureSet/Dashboard/src/Components/Fleet/FleetConsoleView";
import * as FleetDataLoader from "../../../../App/FeatureSet/Dashboard/src/Components/Fleet/FleetDataLoader";
import {
  FLEET_CONSOLE_COPY,
  FLEET_TROUBLESHOOT_STEPS,
  FleetCategory,
  FleetConnectionStatus,
  FleetItem,
  FleetTroubleshootKind,
  filterFleetItems,
  getFleetSummaryCounts,
  sortFleetItems,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Fleet/FleetTypes";
import ProjectProductsStore, {
  ProjectProductsState,
} from "../../../../App/FeatureSet/Dashboard/src/Utils/ProjectProducts/ProjectProductsStore";
import Probe from "../../../Models/DatabaseModels/Probe";
import Route from "../../../Types/API/Route";
import IconProp from "../../../Types/Icon/IconProp";
import ObjectID from "../../../Types/ObjectID";
import ProductKey from "../../../Types/Product/ProductKey";
import { getEmptyProjectProductsAnswer } from "../../../Types/Product/ProjectProductsAnswer";
import { ServerProductOffReason } from "../../../Types/Product/ServerProductOffReason";
import Navigation from "../../../UI/Utils/Navigation";
import ProjectUtil from "../../../UI/Utils/Project";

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
 * Unified Fleet Console (Agents, Probes & Connections, #11670):
 * verifies summary counts, worst-first sorting, filtering (search, category,
 * status, attentionOnly, outdatedOnly), Probes & Runners cross-links,
 * clickable resource links, AgentVersion/ProbeVersionElement display, and
 * 1-click Upgrade / Troubleshoot modals.
 */

const PROJECT_ID: string = "11670000-0000-4000-8000-000000000003";

let mockProductsState: ProjectProductsState = {
  isFresh: true,
  error: null,
  answer: {
    ...getEmptyProjectProductsAnswer(),
    offOnServer: {},
    usage: {},
    hidden: [],
  },
};

function makeProbeRecord(): Probe {
  const probe: Probe = new Probe();
  probe._id = "11670000-0000-4000-8000-000000000501";
  probe.name = "eu-west-probe";
  probe.isGlobalProbe = false;
  probe.lastAlive = new Date("2026-11-28T10:00:00.000Z");
  return probe;
}

function sampleFleet(): Array<FleetItem> {
  return [
    {
      id: "host:1",
      recordId: "11670000-0000-4000-8000-000000000101",
      name: "prod-web-01",
      typeLabel: "OpAMP Host Collector",
      category: FleetCategory.HostCollector,
      icon: IconProp.ServerStack,
      status: FleetConnectionStatus.Connected,
      version: "0.140.0",
      agentKind: AgentKind.HostCollector,
      isOutdated: true,
      latestVersion: "0.165.0",
      lastSeenAt: new Date("2026-11-29T12:00:00.000Z"),
      resourceRoute: new Route(
        `/dashboard/${PROJECT_ID}/hosts/11670000-0000-4000-8000-000000000101`,
      ),
      setupGuideRoute: new Route(`/dashboard/${PROJECT_ID}/hosts/setup`),
      troubleshootKind: FleetTroubleshootKind.Collector,
    },
    {
      id: "k8s:1",
      recordId: "11670000-0000-4000-8000-000000000201",
      name: "prod-eks-cluster",
      typeLabel: "Kubernetes Agent",
      category: FleetCategory.KubernetesAgent,
      icon: IconProp.Kubernetes,
      status: FleetConnectionStatus.Connected,
      version: "18.1.0",
      agentKind: AgentKind.KubernetesAgent,
      isOutdated: false,
      lastSeenAt: new Date("2026-11-29T12:01:00.000Z"),
      resourceRoute: new Route(
        `/dashboard/${PROJECT_ID}/kubernetes/clusters/11670000-0000-4000-8000-000000000201`,
      ),
      troubleshootKind: FleetTroubleshootKind.Collector,
    },
    {
      id: "probe:1",
      recordId: "11670000-0000-4000-8000-000000000501",
      name: "eu-west-probe",
      typeLabel: "Custom Probe",
      category: FleetCategory.Probe,
      icon: IconProp.Signal,
      status: FleetConnectionStatus.Disconnected,
      probeRecord: makeProbeRecord(),
      isOutdated: false,
      lastSeenAt: new Date("2026-11-28T10:00:00.000Z"),
      resourceRoute: new Route(
        `/dashboard/${PROJECT_ID}/monitors/settings/probes/11670000-0000-4000-8000-000000000501`,
      ),
      troubleshootKind: FleetTroubleshootKind.Probe,
    },
    {
      id: "cloud:1",
      recordId: "11670000-0000-4000-8000-000000000601",
      name: "AWS Production",
      typeLabel: "Cloud Connection",
      category: FleetCategory.CloudAndConnector,
      icon: IconProp.Cloud,
      status: FleetConnectionStatus.Error,
      statusDetail: "AccessDenied: sts:AssumeRole failed",
      isOutdated: false,
      lastSeenAt: new Date("2026-11-29T11:30:00.000Z"),
      resourceRoute: new Route(`/dashboard/${PROJECT_ID}/cloud/connect`),
      troubleshootKind: FleetTroubleshootKind.Connection,
    },
  ];
}

function renderFleet(): void {
  render(
    <MemoryRouter initialEntries={[`/dashboard/${PROJECT_ID}/inventory/fleet`]}>
      <FleetConsoleView />
    </MemoryRouter>,
  );
}

beforeEach(() => {
  mockProductsState = {
    isFresh: true,
    error: null,
    answer: {
      ...getEmptyProjectProductsAnswer(),
      offOnServer: {},
      usage: {},
      hidden: [],
    },
  };

  jest
    .spyOn(ProjectUtil, "getCurrentProjectId")
    .mockReturnValue(new ObjectID(PROJECT_ID));
  jest.spyOn(Navigation, "navigate").mockImplementation(() => {
    // no-op
  });
  jest.spyOn(ProjectProductsStore, "getState").mockImplementation(() => {
    return mockProductsState;
  });
  jest.spyOn(ProjectProductsStore, "subscribe").mockImplementation(() => {
    return () => {
      // no-op
    };
  });
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("FleetTypes pure helpers", () => {
  test("computes summary counts and sorts worst-first (Error, Disconnected, Outdated, Connected)", () => {
    const items: Array<FleetItem> = sampleFleet();

    expect(getFleetSummaryCounts(items)).toEqual({
      total: 4,
      connected: 2,
      attention: 2,
      outdated: 1,
    });

    const sorted: Array<FleetItem> = sortFleetItems(items);

    expect(
      sorted.map((item: FleetItem): string => {
        return item.id;
      }),
    ).toEqual(["cloud:1", "probe:1", "host:1", "k8s:1"]);
  });

  test("filters by attentionOnly, outdatedOnly, category, status, and search query", () => {
    const items: Array<FleetItem> = sampleFleet();

    expect(
      filterFleetItems(items, {
        searchQuery: "",
        category: null,
        status: null,
        attentionOnly: true,
        outdatedOnly: false,
      }).map((i: FleetItem): string => {
        return i.id;
      }),
    ).toEqual(["probe:1", "cloud:1"]);

    expect(
      filterFleetItems(items, {
        searchQuery: "",
        category: null,
        status: null,
        outdatedOnly: true,
      }).map((i: FleetItem): string => {
        return i.id;
      }),
    ).toEqual(["host:1"]);

    expect(
      filterFleetItems(items, {
        searchQuery: "assumerole",
        category: null,
        status: null,
        outdatedOnly: false,
      }).map((i: FleetItem): string => {
        return i.id;
      }),
    ).toEqual(["cloud:1"]);

    expect(
      filterFleetItems(items, {
        searchQuery: "",
        category: FleetCategory.KubernetesAgent,
        status: FleetConnectionStatus.Connected,
        outdatedOnly: false,
      }).map((i: FleetItem): string => {
        return i.id;
      }),
    ).toEqual(["k8s:1"]);
  });

  test("defines troubleshooting steps for every FleetTroubleshootKind", () => {
    for (const kind of Object.values(FleetTroubleshootKind)) {
      expect(FLEET_TROUBLESHOOT_STEPS[kind].length).toBeGreaterThanOrEqual(3);
    }
  });
});

describe("FleetConsoleView component", () => {
  test("renders summary KPIs, Probes & Runners cross-links, clickable rows, and quick filters", async () => {
    jest.spyOn(FleetDataLoader, "loadProjectFleet").mockResolvedValue({
      items: sortFleetItems(sampleFleet()),
      hadPartialFailure: false,
    });

    renderFleet();

    await waitFor(() => {
      expect(screen.getByTestId("fleet-table")).toBeInTheDocument();
    });

    // Probes and Runners cross-links preserve existing deep routes.
    expect(screen.getByTestId("fleet-link-probes")).toHaveAttribute(
      "href",
      `/dashboard/${PROJECT_ID}/monitors/settings/probes`,
    );
    expect(screen.getByTestId("fleet-link-runners")).toHaveAttribute(
      "href",
      `/dashboard/${PROJECT_ID}/runbooks/runners`,
    );

    // Summary KPIs reflect total=4, connected=2, attention=2, outdated=1.
    expect(screen.getByTestId("fleet-summary-total")).toHaveTextContent("4");
    expect(screen.getByTestId("fleet-summary-connected")).toHaveTextContent(
      "2",
    );
    expect(screen.getByTestId("fleet-summary-attention")).toHaveTextContent(
      "2",
    );
    expect(screen.getByTestId("fleet-summary-outdated")).toHaveTextContent("1");

    // Resource links point directly to each target resource.
    expect(screen.getByTestId("fleet-resource-link-host:1")).toHaveAttribute(
      "href",
      `/dashboard/${PROJECT_ID}/hosts/11670000-0000-4000-8000-000000000101`,
    );

    // Clicking "Needs Attention" filters to Disconnected + Error rows.
    fireEvent.click(screen.getByTestId("fleet-summary-attention"));
    expect(screen.getByTestId("fleet-row-cloud:1")).toBeInTheDocument();
    expect(screen.getByTestId("fleet-row-probe:1")).toBeInTheDocument();
    expect(screen.queryByTestId("fleet-row-k8s:1")).toBeNull();

    // Clicking "Update Available" filters to outdated rows only.
    fireEvent.click(screen.getByTestId("fleet-summary-outdated"));
    expect(screen.getByTestId("fleet-row-host:1")).toBeInTheDocument();
    expect(screen.queryByTestId("fleet-row-cloud:1")).toBeNull();

    // Clear filters restores all 4 rows.
    fireEvent.click(screen.getByTestId("fleet-clear-filters"));
    expect(screen.getByTestId("fleet-row-k8s:1")).toBeInTheDocument();

    // Search filters by text and shows filtered-empty state on mismatch.
    fireEvent.change(screen.getByTestId("fleet-search-input"), {
      target: { value: "eu-west" },
    });
    expect(screen.getByTestId("fleet-row-probe:1")).toBeInTheDocument();
    expect(screen.queryByTestId("fleet-row-host:1")).toBeNull();

    fireEvent.change(screen.getByTestId("fleet-search-input"), {
      target: { value: "does-not-exist" },
    });
    expect(screen.getByTestId("fleet-filtered-empty")).toBeInTheDocument();
  });

  test("opens AgentUpgradeModal for outdated agents and FleetTroubleshootModal for errors", async () => {
    jest.spyOn(FleetDataLoader, "loadProjectFleet").mockResolvedValue({
      items: sortFleetItems(sampleFleet()),
      hadPartialFailure: false,
    });

    renderFleet();

    await waitFor(() => {
      expect(screen.getByTestId("fleet-table")).toBeInTheDocument();
    });

    // 1-click Upgrade on outdated Host Collector delegates to AgentUpgradeModal.
    fireEvent.click(screen.getByTestId("fleet-action-host:1"));
    expect(screen.getByTestId("mock-agent-upgrade-modal")).toHaveAttribute(
      "data-kind",
      AgentKind.HostCollector,
    );
    fireEvent.click(screen.getByText("Close upgrade"));
    expect(screen.queryByTestId("mock-agent-upgrade-modal")).toBeNull();

    // 1-click Troubleshoot on failing Cloud Connection shows error & checklist.
    fireEvent.click(screen.getByTestId("fleet-action-cloud:1"));
    expect(screen.getByTestId("fleet-troubleshoot-dialog")).toBeInTheDocument();
    expect(screen.getByTestId("fleet-troubleshoot-error")).toHaveTextContent(
      "AccessDenied: sts:AssumeRole failed",
    );
  });

  test("renders empty state when no fleet resources are connected and hides off-product cross-links", async () => {
    mockProductsState = {
      isFresh: true,
      error: null,
      answer: {
        ...getEmptyProjectProductsAnswer(),
        offOnServer: {
          [ProductKey.Monitors]: ServerProductOffReason.SwitchedOff,
          [ProductKey.Runbooks]: ServerProductOffReason.SwitchedOff,
        },
        usage: {},
        hidden: [],
      },
    };

    jest.spyOn(FleetDataLoader, "loadProjectFleet").mockResolvedValue({
      items: [],
      hadPartialFailure: false,
    });

    renderFleet();

    await waitFor(() => {
      expect(screen.getByTestId("fleet-empty-state")).toBeInTheDocument();
    });

    expect(screen.getByText(FLEET_CONSOLE_COPY.emptyTitle)).toBeInTheDocument();
    expect(screen.queryByTestId("fleet-link-probes")).toBeNull();
    expect(screen.queryByTestId("fleet-link-runners")).toBeNull();
  });
});
