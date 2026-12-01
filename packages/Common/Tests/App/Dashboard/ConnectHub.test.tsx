import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import * as React from "react";
import { MemoryRouter } from "react-router-dom";
import {
  CONNECT_CATEGORIES,
  CONNECT_HUB_COPY,
  CONNECT_SOURCES,
  ConnectCategoryDefinition,
  ConnectCategoryGroup,
  ConnectCategoryId,
  ConnectSourceItem,
  getFilteredConnectGroups,
  isConnectSourceEnabled,
  isConnectSourceInUse,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Connect/ConnectHubCatalog";
import ConnectHubView from "../../../../App/FeatureSet/Dashboard/src/Components/Connect/ConnectHubView";
import PageMap from "../../../../App/FeatureSet/Dashboard/src/Utils/PageMap";
import RouteMap from "../../../../App/FeatureSet/Dashboard/src/Utils/RouteMap";
import ProjectProductsStore, {
  ProjectProductsState,
} from "../../../../App/FeatureSet/Dashboard/src/Utils/ProjectProducts/ProjectProductsStore";
import ObjectID from "../../../Types/ObjectID";
import ProductKey from "../../../Types/Product/ProductKey";
import { getEmptyProjectProductsAnswer } from "../../../Types/Product/ProjectProductsAnswer";
import { ProductUsage } from "../../../Types/Product/ProductUsage";
import { ServerProductOffReason } from "../../../Types/Product/ServerProductOffReason";
import ProjectUtil from "../../../UI/Utils/Project";

/*
 * Unified "Connect / Data Sources" Hub (#11670):
 * verifies the 11 operational categories, product gating, live "In use"
 * badges, keyword search, category filtering, empty state, and Fleet bridge.
 */

const PROJECT_ID: string = "11670000-0000-4000-8000-000000000001";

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

function renderConnectHub(): void {
  render(
    <MemoryRouter initialEntries={[`/dashboard/${PROJECT_ID}/connect`]}>
      <ConnectHubView />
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
  jest.spyOn(ProjectProductsStore, "getState").mockImplementation(() => {
    return mockProductsState;
  });
  jest.spyOn(ProjectProductsStore, "subscribe").mockImplementation(() => {
    return () => {
      // no-op unsubscribe
    };
  });
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("ConnectHubCatalog", () => {
  test("covers all 11 operational jobs and maps every source to a real RouteMap entry", () => {
    expect(
      CONNECT_CATEGORIES.map(
        (c: ConnectCategoryDefinition): ConnectCategoryId => {
          return c.id;
        },
      ),
    ).toEqual([
      ConnectCategoryId.WebsitesAndApis,
      ConnectCategoryId.ServersAndVms,
      ConnectCategoryId.Kubernetes,
      ConnectCategoryId.CloudAccounts,
      ConnectCategoryId.Containers,
      ConnectCategoryId.Virtualization,
      ConnectCategoryId.DatabasesAndQueues,
      ConnectCategoryId.NetworkAndStorage,
      ConnectCategoryId.ApplicationTelemetry,
      ConnectCategoryId.DataAndSecurity,
      ConnectCategoryId.ChatAndIntegrations,
    ]);

    const groups: Array<ConnectCategoryGroup> = getFilteredConnectGroups({
      offProducts: [],
      selectedCategory: null,
      searchQuery: "",
    });

    expect(groups).toHaveLength(11);

    for (const item of CONNECT_SOURCES) {
      expect(RouteMap[item.pageMap]).toBeDefined();
      expect(item.title.length).toBeGreaterThan(0);
      expect(item.description.length).toBeGreaterThan(0);
      expect(item.keywords.length).toBeGreaterThan(0);
    }
  });

  test("gates sources by server-disabled products and respects anyProductSuffices", () => {
    const infraSetup: ConnectSourceItem = CONNECT_SOURCES.find(
      (item: ConnectSourceItem): boolean => {
        return item.id === "infrastructure-guided-setup";
      },
    )!;
    const hosts: ConnectSourceItem = CONNECT_SOURCES.find(
      (item: ConnectSourceItem): boolean => {
        return item.id === "hosts-server-vm";
      },
    )!;
    const importer: ConnectSourceItem = CONNECT_SOURCES.find(
      (item: ConnectSourceItem): boolean => {
        return item.id === "import-from-tool";
      },
    )!;

    expect(infraSetup.pageMap).toBe(PageMap.INFRASTRUCTURE_GUIDED_SETUP);
    expect(isConnectSourceEnabled(hosts, [ProductKey.Hosts])).toBe(false);
    // Guided setup stays enabled while Kubernetes, Cloud, or Docker remain on.
    expect(isConnectSourceEnabled(infraSetup, [ProductKey.Hosts])).toBe(true);
    expect(
      isConnectSourceEnabled(infraSetup, [
        ProductKey.Hosts,
        ProductKey.Kubernetes,
        ProductKey.Cloud,
        ProductKey.Docker,
      ]),
    ).toBe(false);
    // Product-free sources like Importer remain enabled.
    expect(isConnectSourceEnabled(importer, [ProductKey.Hosts])).toBe(true);
  });

  test("marks a source in use when any of its products is in use", () => {
    const k8s: ConnectSourceItem = CONNECT_SOURCES.find(
      (item: ConnectSourceItem): boolean => {
        return item.id === "kubernetes-cluster";
      },
    )!;
    const slack: ConnectSourceItem = CONNECT_SOURCES.find(
      (item: ConnectSourceItem): boolean => {
        return item.id === "slack";
      },
    )!;

    expect(
      isConnectSourceInUse(k8s, {
        [ProductKey.Kubernetes]: ProductUsage.InUse,
      }),
    ).toBe(true);
    expect(isConnectSourceInUse(k8s, {})).toBe(false);
    expect(isConnectSourceInUse(slack, {})).toBe(false);
  });

  test("filters by keyword and category accurately", () => {
    const proxmoxResults: Array<ConnectCategoryGroup> =
      getFilteredConnectGroups({
        offProducts: [],
        selectedCategory: null,
        searchQuery: "proxmox",
      });

    expect(proxmoxResults).toHaveLength(1);
    expect(proxmoxResults[0]!.category.id).toBe(
      ConnectCategoryId.Virtualization,
    );
    expect(
      proxmoxResults[0]!.items.map((item: ConnectSourceItem): string => {
        return item.id;
      }),
    ).toContain("proxmox-cluster");

    const k8sOnly: Array<ConnectCategoryGroup> = getFilteredConnectGroups({
      offProducts: [],
      selectedCategory: ConnectCategoryId.Kubernetes,
      searchQuery: "",
    });

    expect(k8sOnly).toHaveLength(1);
    expect(k8sOnly[0]!.category.id).toBe(ConnectCategoryId.Kubernetes);
  });
});

describe("ConnectHubView", () => {
  test("renders heading, categories, guided setup & in-use pills, and Fleet bridge", () => {
    mockProductsState = {
      isFresh: true,
      error: null,
      answer: {
        ...getEmptyProjectProductsAnswer(),
        offOnServer: {},
        usage: {
          [ProductKey.Hosts]: ProductUsage.InUse,
          [ProductKey.Kubernetes]: ProductUsage.InUse,
        },
        hidden: [],
      },
    };

    renderConnectHub();

    expect(screen.getByText(CONNECT_HUB_COPY.heading)).toBeInTheDocument();
    expect(screen.getByTestId("connect-hub-view-fleet")).toHaveAttribute(
      "href",
      `/dashboard/${PROJECT_ID}/inventory/fleet`,
    );

    const infraCard: HTMLElement = screen.getByTestId(
      "connect-hub-source-infrastructure-guided-setup",
    );

    expect(infraCard).toHaveAttribute(
      "href",
      `/dashboard/${PROJECT_ID}/infrastructure/setup`,
    );
    expect(infraCard).toHaveTextContent(CONNECT_HUB_COPY.guidedSetupBadge);
    expect(infraCard).toHaveTextContent(CONNECT_HUB_COPY.connectedBadge);
  });

  test("filters by search and category and recovers from empty state", () => {
    renderConnectHub();

    fireEvent.click(
      screen.getByTestId(
        `connect-hub-category-${ConnectCategoryId.Containers}`,
      ),
    );
    expect(
      screen.getByTestId(`connect-hub-group-${ConnectCategoryId.Containers}`),
    ).toBeInTheDocument();
    expect(
      screen.queryByTestId(`connect-hub-group-${ConnectCategoryId.Kubernetes}`),
    ).toBeNull();

    // Clear category and search by keyword.
    fireEvent.click(screen.getByTestId("connect-hub-category-all"));
    fireEvent.change(screen.getByTestId("connect-hub-search"), {
      target: { value: "pagerduty" },
    });
    expect(
      screen.getByTestId("connect-hub-source-import-from-tool"),
    ).toBeInTheDocument();

    // Nonsense query renders empty state and Clear search resets it.
    fireEvent.change(screen.getByTestId("connect-hub-search"), {
      target: { value: "zzzz-no-such-source" },
    });
    expect(screen.getByTestId("connect-hub-empty")).toBeInTheDocument();

    fireEvent.click(screen.getByText(CONNECT_HUB_COPY.clearSearch));
    expect(screen.queryByTestId("connect-hub-empty")).toBeNull();
    expect(screen.getByTestId("connect-hub-groups")).toBeInTheDocument();
  });

  test("hides Fleet bridge when Inventory is off on the server", () => {
    mockProductsState = {
      isFresh: true,
      error: null,
      answer: {
        ...getEmptyProjectProductsAnswer(),
        offOnServer: {
          [ProductKey.Inventory]: ServerProductOffReason.SwitchedOff,
        },
        usage: {},
        hidden: [],
      },
    };

    renderConnectHub();

    expect(screen.queryByTestId("connect-hub-view-fleet")).toBeNull();
  });
});
