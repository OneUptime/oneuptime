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
import path from "path";
import * as React from "react";
import { MemoryRouter } from "react-router-dom";
import { AgentKind } from "../../../../App/FeatureSet/Dashboard/src/Components/AgentVersion/AgentKind";
import FleetConsoleView, {
  FLEET_AUTO_REFRESH_INTERVAL_MS,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Fleet/FleetConsoleView";
import * as FleetDataLoader from "../../../../App/FeatureSet/Dashboard/src/Components/Fleet/FleetDataLoader";
import {
  FleetCategory,
  FleetConnectionStatus,
  FleetItem,
  FleetTroubleshootKind,
  getFleetRowPrimaryAction,
  sortFleetItemsBy,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Fleet/FleetTypes";
import ProjectProductsStore, {
  ProjectProductsState,
} from "../../../../App/FeatureSet/Dashboard/src/Utils/ProjectProducts/ProjectProductsStore";
import DatabaseServer from "../../../Models/DatabaseModels/DatabaseServer";
import Probe from "../../../Models/DatabaseModels/Probe";
import Route from "../../../Types/API/Route";
import IconProp from "../../../Types/Icon/IconProp";
import ObjectID from "../../../Types/ObjectID";
import { getEmptyProjectProductsAnswer } from "../../../Types/Product/ProjectProductsAnswer";
import ProjectUtil from "../../../UI/Utils/Project";
import {
  resetTabVisibility,
  setTabVisibility,
  tickOnTheInterval,
} from "./SlowLoadHarness";

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/AgentVersion/AgentUpgradeModal",
  () => {
    return {
      __esModule: true,
      default: (props: { kind: AgentKind; onClose: () => void }) => {
        return (
          <div data-testid="mock-agent-upgrade-modal" data-kind={props.kind}>
            <button type="button" onClick={props.onClose}>
              Close
            </button>
          </div>
        );
      },
    };
  },
);

const PROJECT_ID: string = "12003000-0000-4000-8000-00000000f001";
const DASHBOARD_PAGES_DIR: string = path.resolve(
  __dirname,
  "../../../../App/FeatureSet/Dashboard/src/Pages",
);

const NINE_INFRA_DOCS_PAGES: ReadonlyArray<string> = [
  "Kubernetes",
  "Docker",
  "Database",
  "DockerSwarm",
  "Podman",
  "Ceph",
  "Proxmox",
  "VMware",
  "OpenStack",
];

describe("Connect Hub AddResourceGuide wiring on all 9 Infra Documentation pages (#12003)", () => {
  test.each([...NINE_INFRA_DOCS_PAGES])(
    "Pages/%s/Documentation.tsx renders <AddResourceGuide onboarding={...} /> for live connection verification",
    (product: string) => {
      const filePath: string = path.join(
        DASHBOARD_PAGES_DIR,
        product,
        "Documentation.tsx",
      );
      const source: string = fs.readFileSync(filePath, "utf8");

      expect(source).toContain("AddResourceGuide");
      expect(source).toContain("<AddResourceGuide");
      expect(source).toContain("onboarding=");
    },
  );
});

describe("FleetDataLoader passive DatabaseServer filtering (#12003)", () => {
  test("excludes passively-discovered databases with no collector fields so they never raise false-positive Disconnected alarms", () => {
    const passiveDb: DatabaseServer = new DatabaseServer();
    passiveDb._id = "db-passive";
    passiveDb.name = "orders-pg";
    passiveDb.lastSeenAt = new Date();

    const activeDbWithStatus: DatabaseServer = new DatabaseServer();
    activeDbWithStatus._id = "db-status";
    activeDbWithStatus.otelCollectorStatus = "connected";

    const activeDbWithVersion: DatabaseServer = new DatabaseServer();
    activeDbWithVersion._id = "db-version";
    activeDbWithVersion.agentVersion = "1.2.3";

    const activeDbWithHeartbeat: DatabaseServer = new DatabaseServer();
    activeDbWithHeartbeat._id = "db-heartbeat";
    activeDbWithHeartbeat.collectorLastSeenAt = new Date();

    expect(FleetDataLoader.hasDatabaseServerCollector(passiveDb)).toBe(false);
    expect(FleetDataLoader.hasDatabaseServerCollector(activeDbWithStatus)).toBe(
      true,
    );
    expect(
      FleetDataLoader.hasDatabaseServerCollector(activeDbWithVersion),
    ).toBe(true);
    expect(
      FleetDataLoader.hasDatabaseServerCollector(activeDbWithHeartbeat),
    ).toBe(true);
  });
});

describe("Fleet Console accuracy, sorting, Probe upgrade, Broken+Outdated priority & auto-refresh (#12003)", () => {
  const mockProductsState: ProjectProductsState = {
    isFresh: true,
    error: null,
    answer: {
      ...getEmptyProjectProductsAnswer(),
      offOnServer: {},
      usage: {},
      hidden: [],
    },
  };

  beforeEach(() => {
    jest
      .spyOn(ProjectUtil, "getCurrentProjectId")
      .mockReturnValue(new ObjectID(PROJECT_ID));
    jest
      .spyOn(ProjectProductsStore, "getState")
      .mockReturnValue(mockProductsState);
    jest.spyOn(ProjectProductsStore, "subscribe").mockReturnValue(() => {
      // no-op
    });
  });

  afterEach(() => {
    cleanup();
    jest.useRealTimers();
    jest.restoreAllMocks();
    resetTabVisibility();
  });

  test("prioritizes Troubleshoot over Upgrade for agents that are BOTH Broken and Outdated, while exposing an Upgrade tab", async () => {
    const brokenOutdatedAgent: FleetItem = {
      id: "host:broken",
      recordId: "host-1",
      name: "edge-node-01",
      typeLabel: "OpAMP Host Collector",
      category: FleetCategory.HostCollector,
      icon: IconProp.ServerStack,
      status: FleetConnectionStatus.Error,
      statusDetail: "TLS handshake timeout to ingest endpoint",
      version: "0.140.0",
      agentKind: AgentKind.HostCollector,
      isOutdated: true,
      latestVersion: "0.165.0",
      lastSeenAt: new Date(Date.now() - 120_000),
      resourceRoute: new Route(`/dashboard/${PROJECT_ID}/hosts/host-1`),
      setupGuideRoute: new Route(`/dashboard/${PROJECT_ID}/hosts/setup`),
      troubleshootKind: FleetTroubleshootKind.Collector,
    };

    expect(getFleetRowPrimaryAction(brokenOutdatedAgent)).toEqual({
      label: "Troubleshoot",
      mode: "troubleshoot",
    });

    jest.spyOn(FleetDataLoader, "loadProjectFleet").mockResolvedValue({
      items: [brokenOutdatedAgent],
      hadPartialFailure: false,
    });

    render(
      <MemoryRouter>
        <FleetConsoleView />
      </MemoryRouter>,
    );

    const actionButton: HTMLElement = await screen.findByTestId(
      "fleet-action-host:broken",
    );
    expect(actionButton).toHaveTextContent("Troubleshoot");

    fireEvent.click(actionButton);

    // Opens Troubleshooting first with statusDetail visible AND an Upgrade tab ready.
    const dialog: HTMLElement = await screen.findByTestId(
      "fleet-troubleshoot-dialog",
    );
    expect(
      within(dialog).getByTestId("fleet-troubleshoot-error"),
    ).toHaveTextContent("TLS handshake timeout to ingest endpoint");
    expect(
      within(dialog).getByTestId("fleet-modal-tab-upgrade"),
    ).toBeInTheDocument();

    // Switching to Upgrade opens AgentUpgradeModal.
    fireEvent.click(within(dialog).getByTestId("fleet-modal-tab-upgrade"));
    expect(
      await screen.findByTestId("mock-agent-upgrade-modal"),
    ).toBeInTheDocument();
  });

  test("supports Probe upgrade instructions when an outdated custom Probe is opened", async () => {
    const probe: Probe = new Probe();
    probe._id = "probe-outdated";
    probe.name = "us-east-probe";
    probe.isGlobalProbe = false;
    probe.reportedVersion = "17.0.0";
    probe.lastAlive = new Date(Date.now() - 30_000);

    const probeItem: FleetItem = {
      id: "probe:outdated",
      recordId: "probe-outdated",
      name: "us-east-probe",
      typeLabel: "Custom Probe",
      category: FleetCategory.Probe,
      icon: IconProp.Signal,
      status: FleetConnectionStatus.Connected,
      probeRecord: probe,
      isOutdated: true,
      lastSeenAt: probe.lastAlive,
      resourceRoute: new Route(
        `/dashboard/${PROJECT_ID}/monitors/settings/probes/probe-outdated`,
      ),
      troubleshootKind: FleetTroubleshootKind.Probe,
    };

    expect(getFleetRowPrimaryAction(probeItem)).toEqual({
      label: "Upgrade",
      mode: "upgrade",
    });

    jest.spyOn(FleetDataLoader, "loadProjectFleet").mockResolvedValue({
      items: [probeItem],
      hadPartialFailure: false,
    });

    render(
      <MemoryRouter>
        <FleetConsoleView />
      </MemoryRouter>,
    );

    const actionButton: HTMLElement = await screen.findByTestId(
      "fleet-action-probe:outdated",
    );
    expect(actionButton).toHaveTextContent("Upgrade");

    fireEvent.click(actionButton);

    expect(
      await screen.findByTestId("fleet-probe-upgrade-panel"),
    ).toBeInTheDocument();
    expect(screen.getByText(/How to update this probe/)).toBeInTheDocument();
  });

  test("formats Last Heartbeat as relative time, supports sortable columns, and runs visibility-aware 30s auto-refresh", async () => {
    jest.useFakeTimers();
    // Auto-refresh spreads each read by up to 10%; pinned, it is every 30 s.
    tickOnTheInterval();

    const itemAlpha: FleetItem = {
      id: "host:alpha",
      recordId: "alpha",
      name: "alpha-host",
      typeLabel: "OpAMP Host Collector",
      category: FleetCategory.HostCollector,
      icon: IconProp.ServerStack,
      status: FleetConnectionStatus.Connected,
      version: "0.165.0",
      agentKind: AgentKind.HostCollector,
      isOutdated: false,
      lastSeenAt: new Date(Date.now() - 5 * 60_000),
      resourceRoute: new Route(`/dashboard/${PROJECT_ID}/hosts/alpha`),
      troubleshootKind: FleetTroubleshootKind.Collector,
    };
    const itemZeta: FleetItem = {
      id: "host:zeta",
      recordId: "zeta",
      name: "zeta-host",
      typeLabel: "Kubernetes Agent",
      category: FleetCategory.KubernetesAgent,
      icon: IconProp.Kubernetes,
      status: FleetConnectionStatus.Connected,
      version: "18.1.0",
      agentKind: AgentKind.KubernetesAgent,
      isOutdated: false,
      lastSeenAt: new Date(Date.now() - 60_000),
      resourceRoute: new Route(
        `/dashboard/${PROJECT_ID}/kubernetes/clusters/zeta`,
      ),
      troubleshootKind: FleetTroubleshootKind.Collector,
    };

    expect(
      sortFleetItemsBy([itemAlpha, itemZeta], {
        column: "resource",
        direction: "desc",
      }).map((i: FleetItem): string => {
        return i.id;
      }),
    ).toEqual(["host:zeta", "host:alpha"]);

    const loadSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(FleetDataLoader, "loadProjectFleet")
      .mockResolvedValue({
        items: [itemAlpha, itemZeta],
        hadPartialFailure: false,
      });

    render(
      <MemoryRouter>
        <FleetConsoleView />
      </MemoryRouter>,
    );

    await waitFor(() => {
      expect(screen.getByTestId("fleet-table")).toBeInTheDocument();
    });

    // Relative heartbeat text is displayed.
    expect(screen.getByTestId("fleet-heartbeat-host:alpha")).toHaveTextContent(
      /ago/,
    );

    // Click Target Resource sort header twice to reverse order.
    fireEvent.click(screen.getByTestId("fleet-sort-resource"));
    fireEvent.click(screen.getByTestId("fleet-sort-resource"));
    const rows: Array<HTMLElement> = screen
      .getByTestId("fleet-table")
      .querySelectorAll("tbody tr") as unknown as Array<HTMLElement>;
    expect(rows[0]).toHaveAttribute("data-testid", "fleet-row-host:zeta");

    // Enable 30s auto-refresh toggle.
    expect(loadSpy).toHaveBeenCalledTimes(1);
    fireEvent.click(screen.getByTestId("fleet-auto-refresh-toggle"));
    expect(screen.getByTestId("fleet-auto-refresh-toggle")).toHaveAttribute(
      "aria-checked",
      "true",
    );

    // Visible tab triggers refresh after 30s.
    await act(async () => {
      jest.advanceTimersByTime(FLEET_AUTO_REFRESH_INTERVAL_MS);
    });
    expect(loadSpy).toHaveBeenCalledTimes(2);

    // Hidden tab skips background polling.
    await setTabVisibility("hidden");
    await act(async () => {
      jest.advanceTimersByTime(FLEET_AUTO_REFRESH_INTERVAL_MS);
    });
    expect(loadSpy).toHaveBeenCalledTimes(2);
  });
});
