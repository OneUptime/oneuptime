import {
  afterEach,
  beforeAll,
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
import { createInstance, i18n } from "i18next";
import * as React from "react";
import { I18nextProvider, initReactI18next } from "react-i18next";
import { MemoryRouter } from "react-router-dom";
import ExploreProducts from "../../../../App/FeatureSet/Dashboard/src/Components/Home/ExploreProducts";
import DashboardNavbar from "../../../../App/FeatureSet/Dashboard/src/Components/NavBar/NavBar";
import englishLocale from "../../../../App/FeatureSet/Dashboard/src/Locales/en.json";
import KubernetesClusterSideMenu from "../../../../App/FeatureSet/Dashboard/src/Pages/Kubernetes/View/SideMenu";
import OpenStackCloudSideMenu from "../../../../App/FeatureSet/Dashboard/src/Pages/OpenStack/View/SideMenu";
import RumApplicationViewSideMenu from "../../../../App/FeatureSet/Dashboard/src/Pages/Rum/View/SideMenu";
import SecurityEventsSideMenu from "../../../../App/FeatureSet/Dashboard/src/Pages/SecurityEvents/SideMenu";
import useDashboardNavigationItems, {
  DashboardNavigationItems,
} from "../../../../App/FeatureSet/Dashboard/src/Utils/NavigationItems";
import ConnectedWorkspaces from "../../../../App/FeatureSet/Dashboard/src/Utils/Workspace/ConnectedWorkspaces";
import { orderProductsByUse } from "../../../../App/FeatureSet/Dashboard/src/Utils/ProjectProducts/ProductsMenu";
import ObjectID from "../../../Types/ObjectID";
import ProductKey from "../../../Types/Product/ProductKey";
import { ProductUsage } from "../../../Types/Product/ProductUsage";
import {
  ProjectProductsAnswer,
  getEmptyProjectProductsAnswer,
} from "../../../Types/Product/ProjectProductsAnswer";
import WorkspaceType from "../../../Types/Workspace/WorkspaceType";
import { MoreMenuItem } from "../../../UI/Components/Navbar/NavBar";
import NavBarMenuModal from "../../../UI/Components/Navbar/NavBarMenuModal";
import Navigation from "../../../UI/Utils/Navigation";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import User from "../../../UI/Utils/User";
import { refuseRequestsTo } from "../../Helpers/RealNetworkRequests";
import { stubDashboardSecurityCaseValues } from "./SecurityCaseValuesStub";
import {
  DESKTOP_WIDTH,
  MOBILE_WIDTH,
  PROJECT_ID,
  goTo,
  isExpanded,
  renderMenu,
  sectionBody,
  setViewportWidth,
} from "./SideMenuHarness";

refuseRequestsTo(["/project-products"]);

const translation: i18n = createInstance();
const ORIGINAL_WIDTH: number = window.innerWidth;
const MODEL_ID: string = "0193c0de-1111-4aaa-8bbb-000000000001";

function withTranslation(element: React.ReactElement): React.ReactElement {
  return <I18nextProvider i18n={translation}>{element}</I18nextProvider>;
}

function readCatalog(): DashboardNavigationItems {
  let items: DashboardNavigationItems | undefined = undefined;

  const Probe: () => null = (): null => {
    items = useDashboardNavigationItems();
    return null;
  };

  const { unmount } = render(withTranslation(<Probe />));
  unmount();
  return items!;
}

function visibleSideMenuLinkCount(): number {
  const nav: HTMLElement | null = document.querySelector("nav");

  if (!nav) {
    return 0;
  }

  return Array.from(nav.querySelectorAll("a")).filter(
    (anchor: HTMLAnchorElement): boolean => {
      let current: HTMLElement | null = anchor;

      while (current) {
        if (current.classList.contains("invisible")) {
          return false;
        }
        current = current.parentElement;
      }

      return true;
    },
  ).length;
}

beforeAll(async () => {
  Element.prototype.scrollIntoView = (): void => {};
  await translation.use(initReactI18next).init({
    lng: "en",
    fallbackLng: "en",
    resources: { en: { translation: englishLocale } },
    interpolation: { escapeValue: false },
  });
});

beforeEach(() => {
  window.localStorage.clear();
  setViewportWidth(DESKTOP_WIDTH);
  goTo(`/dashboard/${PROJECT_ID}/home`);
  jest.spyOn(Navigation, "navigate").mockImplementation((): void => {});
  jest.spyOn(ModelAPI, "count").mockResolvedValue(0 as never);
  jest.spyOn(ModelAPI, "getList").mockResolvedValue({
    data: [],
    count: 0,
    skip: 0,
    limit: 10,
  } as never);
  jest.spyOn(ModelAPI, "getItem").mockResolvedValue(null as never);
  jest
    .spyOn(User, "getUserId")
    .mockReturnValue(new ObjectID("80000000-0000-4000-8000-000000000001"));
  stubDashboardSecurityCaseValues();
  ConnectedWorkspaces.reset();
  ConnectedWorkspaces.setConnected(PROJECT_ID, [
    WorkspaceType.Slack,
    WorkspaceType.MicrosoftTeams,
  ]);
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
  window.localStorage.clear();
  ConnectedWorkspaces.reset();
  setViewportWidth(ORIGINAL_WIDTH);
});

describe("consolidated Infrastructure and Cloud hubs (#11667)", () => {
  test("groups Infrastructure's 13 platforms into 4 cohesive hub cards and Cloud's 3 platforms into 1 hub card", () => {
    render(withTranslation(<DashboardNavbar show={true} />));
    fireEvent.click(screen.getByRole("button", { name: "Products" }));

    const dialog: HTMLElement = screen.getByRole("dialog", {
      name: "Products menu",
    });

    fireEvent.click(
      within(dialog).getByRole("button", { name: "Infrastructure" }),
    );
    const infraHubs: Array<HTMLElement> = within(dialog).getAllByTestId(
      "navbar-menu-hub-card",
    );
    expect(
      infraHubs.map((hub: HTMLElement) => {
        return hub.getAttribute("data-hub-id");
      }),
    ).toEqual([
      "hosts-and-network",
      "containers-and-clusters",
      "virtualization-and-private-cloud",
      "storage",
    ]);

    expect(
      within(infraHubs[1]!)
        .getAllByRole("option")
        .map((o: HTMLElement) => {
          return o.querySelector(".truncate")?.textContent;
        }),
    ).toEqual(["Kubernetes", "Docker", "Docker Swarm", "Podman"]);

    expect(
      within(infraHubs[2]!)
        .getAllByRole("option")
        .map((o: HTMLElement) => {
          return o.querySelector(".truncate")?.textContent;
        }),
    ).toEqual(["Proxmox", "OpenStack", "VMware", "XCP-ng"]);

    expect(
      within(infraHubs[3]!)
        .getAllByRole("option")
        .map((o: HTMLElement) => {
          return o.querySelector(".truncate")?.textContent;
        }),
    ).toEqual(["Ceph", "Storage Arrays"]);

    // Cloud consolidates Cloud, App Platforms and Serverless into 1 hub card.
    fireEvent.click(
      within(dialog).getByRole("button", { name: "Infrastructure" }),
    );
    fireEvent.click(within(dialog).getByRole("button", { name: "Cloud" }));

    const cloudHubs: Array<HTMLElement> = within(dialog).getAllByTestId(
      "navbar-menu-hub-card",
    );
    expect(cloudHubs).toHaveLength(1);
    expect(cloudHubs[0]).toHaveAttribute("data-hub-id", "cloud");
    expect(
      within(cloudHubs[0]!)
        .getAllByRole("option")
        .map((o: HTMLElement) => {
          return o.querySelector(".truncate")?.textContent;
        }),
    ).toEqual(["Cloud", "App Platforms", "Serverless"]);
  });

  test("floats a hub to the top when one of its runtimes is in use", () => {
    const catalog: DashboardNavigationItems = readCatalog();
    const answer: ProjectProductsAnswer = getEmptyProjectProductsAnswer();
    answer.usage[ProductKey.VMware] = ProductUsage.InUse;
    const ordered: Array<MoreMenuItem> = orderProductsByUse({
      items: catalog.moreMenuItems,
      answer,
      fixedOrderCategories: catalog.moreMenuCategoriesInFixedOrder,
    });

    render(
      withTranslation(
        <NavBarMenuModal
          items={ordered}
          categoriesOpenByDefault={["Infrastructure"]}
          onClose={() => {}}
        />,
      ),
    );

    const dialog: HTMLElement = screen.getByRole("dialog", {
      name: "Products menu",
    });
    const hubs: Array<HTMLElement> = within(dialog).getAllByTestId(
      "navbar-menu-hub-card",
    );
    expect(hubs[0]).toHaveAttribute(
      "data-hub-id",
      "virtualization-and-private-cloud",
    );
    expect(
      within(hubs[0]!).getAllByRole("option")[0]?.querySelector(".truncate")
        ?.textContent,
    ).toBe("VMware");
  });

  test("searching by hub title returns all matching platforms as flat search results", () => {
    render(withTranslation(<DashboardNavbar show={true} />));
    fireEvent.click(screen.getByRole("button", { name: "Products" }));

    const dialog: HTMLElement = screen.getByRole("dialog", {
      name: "Products menu",
    });
    fireEvent.change(within(dialog).getByRole("combobox"), {
      target: { value: "Containers & Clusters" },
    });

    expect(
      within(dialog).queryAllByTestId("navbar-menu-hub-card"),
    ).toHaveLength(0);
    expect(
      within(dialog)
        .getAllByRole("option")
        .map((o: HTMLElement) => {
          return o.querySelector(".truncate")?.textContent;
        }),
    ).toEqual(["Kubernetes", "Docker", "Docker Swarm", "Podman"]);
  });

  test("groups Infrastructure platforms by hub in the mobile menu and on Home ExploreProducts", () => {
    setViewportWidth(MOBILE_WIDTH);
    render(withTranslation(<DashboardNavbar show={true} />));
    fireEvent.click(screen.getByTestId("mobile-nav-toggle"));
    fireEvent.click(screen.getByRole("button", { name: "Infrastructure" }));

    expect(
      screen
        .getAllByTestId("navbar-mobile-hub-group")
        .map((el: HTMLElement) => {
          return el.getAttribute("data-hub-id");
        }),
    ).toEqual([
      "hosts-and-network",
      "containers-and-clusters",
      "virtualization-and-private-cloud",
      "storage",
    ]);

    cleanup();
    setViewportWidth(DESKTOP_WIDTH);
    render(
      withTranslation(
        <MemoryRouter>
          <ExploreProducts projectId={PROJECT_ID} />
        </MemoryRouter>,
      ),
    );

    fireEvent.click(screen.getByRole("tab", { name: /Infrastructure/ }));
    expect(
      screen.getAllByTestId("home-explore-hub").map((el: HTMLElement) => {
        return el.getAttribute("data-hub-id");
      }),
    ).toEqual([
      "hosts-and-network",
      "containers-and-clusters",
      "virtualization-and-private-cloud",
      "storage",
    ]);
  });

  test("fixes catalog asymmetries: no Ask AI stub, Code in AI & Code, RUM names Product Analytics & Session Replay, Security Events drops SIEM jargon", () => {
    const catalog: DashboardNavigationItems = readCatalog();

    expect(
      catalog.moreMenuItems.find((i: MoreMenuItem) => {
        return i.key === ProductKey.AIChat;
      }),
    ).toBeUndefined();

    const code: MoreMenuItem | undefined = catalog.moreMenuItems.find(
      (i: MoreMenuItem) => {
        return i.key === ProductKey.Code;
      },
    );
    expect(code?.category).toBe("AI & Code");

    const rum: MoreMenuItem | undefined = catalog.moreMenuItems.find(
      (i: MoreMenuItem) => {
        return i.key === ProductKey.Rum;
      },
    );
    expect(rum?.description).toContain("Product Analytics");
    expect(rum?.description).toContain("Session Replay");

    const securityEvents: MoreMenuItem | undefined = catalog.moreMenuItems.find(
      (i: MoreMenuItem) => {
        return i.key === ProductKey.SecurityEvents;
      },
    );
    expect(securityEvents?.description).not.toMatch(/\bSIEM\b/i);
    expect(securityEvents?.description).toContain("Detect threats");
  });
});

describe("default-collapsed mega side menus (#11667)", () => {
  test("OpenStack view opens with <=12 visible items (Basic + Compute) and auto-expands folded sections on visit", async () => {
    goTo(`/dashboard/${PROJECT_ID}/openstack/${MODEL_ID}`);
    await renderMenu(
      <OpenStackCloudSideMenu modelId={new ObjectID(MODEL_ID)} />,
    );

    expect(isExpanded("Basic")).toBe(true);
    expect(isExpanded("Compute")).toBe(true);
    for (const folded of [
      "Control Plane",
      "Network",
      "Storage",
      "Tenancy",
      "Telemetry",
      "Activity",
      "AI",
      "Developer",
      "Advanced",
    ]) {
      expect(isExpanded(folded)).toBe(false);
    }
    expect(visibleSideMenuLinkCount()).toBeLessThanOrEqual(12);

    // Visiting a page inside a folded section opens it automatically.
    cleanup();
    goTo(`/dashboard/${PROJECT_ID}/openstack/${MODEL_ID}/networks`);
    await renderMenu(
      <OpenStackCloudSideMenu modelId={new ObjectID(MODEL_ID)} />,
    );
    expect(isExpanded("Network")).toBe(true);
  });

  test("Kubernetes view opens on Basic + Workloads only and auto-expands Telemetry, Infrastructure, Activity on visit", async () => {
    goTo(`/dashboard/${PROJECT_ID}/kubernetes/${MODEL_ID}`);
    await renderMenu(
      <KubernetesClusterSideMenu
        modelId={new ObjectID(MODEL_ID)}
        resourceCounts={{ routes: 2, services: 10 }}
      />,
    );

    expect(isExpanded("Basic")).toBe(true);
    expect(isExpanded("Workloads")).toBe(true);
    for (const folded of [
      "AI",
      "Telemetry",
      "Networking",
      "Infrastructure",
      "Scaling",
      "Observability",
      "Activity",
      "Developer",
      "Advanced",
    ]) {
      expect(isExpanded(folded)).toBe(false);
    }

    cleanup();
    goTo(`/dashboard/${PROJECT_ID}/kubernetes/${MODEL_ID}/nodes`);
    await renderMenu(
      <KubernetesClusterSideMenu modelId={new ObjectID(MODEL_ID)} />,
    );
    expect(isExpanded("Infrastructure")).toBe(true);
  });

  test("RUM application view opens with <=8 visible items (Basic + Observability) and folds Product Analytics & Session Replay until active", async () => {
    goTo(`/dashboard/${PROJECT_ID}/rum/${MODEL_ID}`);
    await renderMenu(
      <RumApplicationViewSideMenu modelId={new ObjectID(MODEL_ID)} />,
    );

    expect(isExpanded("Basic")).toBe(true);
    expect(isExpanded("Observability")).toBe(true);
    expect(isExpanded("Product Analytics")).toBe(false);
    expect(isExpanded("Session Replay")).toBe(false);
    expect(visibleSideMenuLinkCount()).toBeLessThanOrEqual(8);

    cleanup();
    goTo(`/dashboard/${PROJECT_ID}/rum/${MODEL_ID}/product-analytics-funnels`);
    await renderMenu(
      <RumApplicationViewSideMenu modelId={new ObjectID(MODEL_ID)} />,
    );
    expect(isExpanded("Product Analytics")).toBe(true);
    expect(isExpanded("Session Replay")).toBe(false);
  });

  test("Security Events opens with <=12 visible items (Overview + Security Cases + Events) and folds Playbooks & Detections", async () => {
    goTo(`/dashboard/${PROJECT_ID}/security-events/overview`);
    await renderMenu(<SecurityEventsSideMenu />);

    expect(isExpanded("Overview")).toBe(true);
    expect(isExpanded("Security Cases")).toBe(true);
    expect(isExpanded("Events")).toBe(true);
    expect(isExpanded("Detections")).toBe(false);
    expect(isExpanded("Playbooks")).toBe(false);
    expect(sectionBody("Playbooks")).toHaveClass("invisible");
    expect(visibleSideMenuLinkCount()).toBeLessThanOrEqual(12);
  });
});
