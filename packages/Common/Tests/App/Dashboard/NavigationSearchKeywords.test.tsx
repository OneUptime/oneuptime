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
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/react";
import { createInstance, i18n } from "i18next";
import React from "react";
import { I18nextProvider, initReactI18next } from "react-i18next";
import DashboardNavbar from "../../../../App/FeatureSet/Dashboard/src/Components/NavBar/NavBar";
import englishLocale from "../../../../App/FeatureSet/Dashboard/src/Locales/en.json";
import frenchLocale from "../../../../App/FeatureSet/Dashboard/src/Locales/fr.json";
import PageMap from "../../../../App/FeatureSet/Dashboard/src/Utils/PageMap";
import Route from "../../../Types/API/Route";
import Navigation from "../../../UI/Utils/Navigation";
import {
  DESKTOP_WIDTH,
  PROJECT_ID,
  goTo,
  routeFor,
  setViewportWidth,
} from "./SideMenuHarness";
import { refuseRequestsTo } from "../../Helpers/RealNetworkRequests";

/*
 * The products menu reads which products the project has on
 * (/project-products). These tests leave that read unanswered: refused at
 * once, as the network refused it, and the menu lists every product
 * (Tests/Helpers/RealNetworkRequests.ts).
 */
refuseRequestsTo(["/project-products"]);

/*
 * Render the dashboard's actual NavBar, catalog, translations and search modal.
 * Fixtures carrying their own aliases would let the shared search component
 * pass while the real products still lacked the words users search for.
 */
const translation: i18n = createInstance();
const ORIGINAL_WIDTH: number = window.innerWidth;
const OTHER_PROJECT_ID: string = "7d2a1b3c-4d5e-4f60-9a7b-1c2d3e4f5a6b";

const SEARCH_CASES: Array<[string, string, string]> = [
  ["synthetic monitoring", "Monitors", PageMap.MONITORS],
  ["statuspage", "Status Pages", PageMap.STATUS_PAGES],
  ["outage", "Incidents", PageMap.INCIDENTS],
  ["alarms", "Alerts", PageMap.ALERTS],
  [
    "planned downtime",
    "Scheduled Maintenance",
    PageMap.SCHEDULED_MAINTENANCE_EVENTS,
  ],
  ["syslog", "Logs", PageMap.LOGS],
  ["prometheus", "Metrics", PageMap.METRICS],
  ["error tracking", "Exceptions", PageMap.EXCEPTIONS],
  ["genai", "LLM Observability", PageMap.LLM],
  ["ai / llm", "LLM Observability", PageMap.LLM],
  ["ai agents", "Code", PageMap.CODE],
  // Tasks and Code Repositories became Code, so their words lead there.
  ["tasks", "Code", PageMap.CODE],
  ["ask ai", "Code", PageMap.CODE],
  ["source code", "Code", PageMap.CODE],
  ["github", "Code", PageMap.CODE],
  ["repositories", "Code", PageMap.CODE],
  ["dependency map", "Topology", PageMap.TOPOLOGY],
  ["cmdb", "Inventory", PageMap.INVENTORY],
  ["container monitoring", "Docker", PageMap.DOCKER_HOSTS],
  ["rootless containers", "Podman", PageMap.PODMAN_HOSTS],
  ["pve", "Proxmox", PageMap.PROXMOX_CLUSTERS],
  ["vsphere", "VMware", PageMap.VMWARE_VCENTERS],
  ["internet of things", "IoT", PageMap.IOT_FLEETS],
  ["rados", "Ceph", PageMap.CEPH_CLUSTERS],
  ["container orchestration", "Docker Swarm", PageMap.DOCKER_SWARM_CLUSTERS],
  ["linux", "Hosts", PageMap.HOSTS],
  ["widgets", "Dashboards", PageMap.DASHBOARDS],
  ["integrations", "Workflows", PageMap.WORKFLOWS],
  ["playbooks", "Runbooks", PageMap.RUNBOOKS],
  ["teammates", "Users", PageMap.USERS],
  ["departments", "Teams", PageMap.TEAMS],
  ["api keys", "Project Settings", PageMap.SETTINGS],
  ["RUM", "Real User Monitoring", PageMap.RUM_APPLICATIONS],
  ["frontend", "Real User Monitoring", PageMap.RUM_APPLICATIONS],
  ["front end", "Real User Monitoring", PageMap.RUM_APPLICATIONS],
  ["web vitals", "Real User Monitoring", PageMap.RUM_APPLICATIONS],
  ["product analytics", "Real User Monitoring", PageMap.RUM_APPLICATIONS],
  ["funnels", "Real User Monitoring", PageMap.RUM_APPLICATIONS],
  ["session replay", "Real User Monitoring", PageMap.RUM_APPLICATIONS],
  ["user experience", "Real User Monitoring", PageMap.RUM_APPLICATIONS],
  ["k8s", "Kubernetes", PageMap.KUBERNETES_CLUSTERS],
  ["kubectl", "Kubernetes", PageMap.KUBERNETES_CLUSTERS],
  ["pods", "Kubernetes", PageMap.KUBERNETES_CLUSTERS],
  ["apm", "Services", PageMap.SERVICES],
  ["distributed tracing", "Traces", PageMap.TRACES],
  ["spans", "Traces", PageMap.TRACES],
  ["otel", "Traces", PageMap.TRACES],
  ["opentelemetry", "Traces", PageMap.TRACES],
  ["service level", "SLOs", PageMap.SLOS],
  ["error budget", "SLOs", PageMap.SLOS],
  // Security Events opens on its overview.
  ["siem", "Security Events", PageMap.SECURITY_EVENTS_OVERVIEW],
  ["soar", "Security Events", PageMap.SECURITY_EVENTS_OVERVIEW],
  ["snmp", "Network", PageMap.NETWORK_OVERVIEW],
  ["flamegraph", "Profiles", PageMap.PROFILES],
  ["lambda", "Serverless", PageMap.SERVERLESS_FUNCTIONS],
  /*
   * Cloud opens on its Overview of every account connected to it, and what
   * the accounts cost finds it too.
   */
  ["aws", "Cloud", PageMap.CLOUD_OVERVIEW],
  ["azure", "Cloud", PageMap.CLOUD_OVERVIEW],
  ["gcp", "Cloud", PageMap.CLOUD_OVERVIEW],
  ["ec2", "Cloud", PageMap.CLOUD_OVERVIEW],
  ["iaas", "Cloud", PageMap.CLOUD_OVERVIEW],
  ["cloud costs", "Cloud", PageMap.CLOUD_OVERVIEW],
  ["finops", "Cloud", PageMap.CLOUD_OVERVIEW],
  ["rightsizing", "Cloud", PageMap.CLOUD_OVERVIEW],
  /*
   * The apps a managed platform runs were Cloud's environments; the
   * platforms' names find App Platforms, on its Overview.
   */
  ["paas", "App Platforms", PageMap.APP_PLATFORMS_OVERVIEW],
  ["fargate", "App Platforms", PageMap.APP_PLATFORMS_OVERVIEW],
  ["aws ecs", "App Platforms", PageMap.APP_PLATFORMS_OVERVIEW],
  ["elastic beanstalk", "App Platforms", PageMap.APP_PLATFORMS_OVERVIEW],
  ["cloud run", "App Platforms", PageMap.APP_PLATFORMS_OVERVIEW],
  ["app engine", "App Platforms", PageMap.APP_PLATFORMS_OVERVIEW],
  ["app service", "App Platforms", PageMap.APP_PLATFORMS_OVERVIEW],
  ["container apps", "App Platforms", PageMap.APP_PLATFORMS_OVERVIEW],
  ["oncall", "On-Call", PageMap.ON_CALL_DUTY],
  ["escalation", "On-Call", PageMap.ON_CALL_DUTY],
  // On-Call Duty became On-Call (#6817): its old name still finds it.
  ["on-call duty", "On-Call", PageMap.ON_CALL_DUTY],
  ["rca", "Insights", PageMap.AI_INSIGHTS],
  ["postgres", "Databases", PageMap.DATABASE_SERVERS],
  ["mysql", "Databases", PageMap.DATABASE_SERVERS],
  ["redis", "Databases", PageMap.DATABASE_SERVERS],
  ["mongodb", "Databases", PageMap.DATABASE_SERVERS],
  ["sql server", "Databases", PageMap.DATABASE_SERVERS],
  ["kafka", "Queues", PageMap.MESSAGE_QUEUES],
  ["rabbitmq", "Queues", PageMap.MESSAGE_QUEUES],
  ["sqs", "Queues", PageMap.MESSAGE_QUEUES],
  ["service bus", "Queues", PageMap.MESSAGE_QUEUES],
  ["pub/sub", "Queues", PageMap.MESSAGE_QUEUES],
  ["consumer lag", "Queues", PageMap.MESSAGE_QUEUES],
  ["dead letter", "Queues", PageMap.MESSAGE_QUEUES],
  ["message queue", "Queues", PageMap.MESSAGE_QUEUES],
];

function navbar(): React.ReactElement {
  return (
    <I18nextProvider i18n={translation}>
      <DashboardNavbar show={true} />
    </I18nextProvider>
  );
}

function openProducts(): void {
  fireEvent.click(screen.getByRole("button", { name: "Products" }));
  expect(screen.getByRole("dialog", { name: "Products menu" })).toBeVisible();
}

function queryFor(value: string): void {
  fireEvent.change(screen.getByRole("combobox"), {
    target: { value },
  });
}

function productLink(pageMapKey: string): HTMLElement {
  const href: string = routeFor(pageMapKey);
  const link: HTMLElement | undefined = within(screen.getByRole("listbox"))
    .queryAllByRole("link")
    .find((candidate: HTMLElement): boolean => {
      return candidate.getAttribute("href") === href;
    });

  if (!link) {
    throw new Error(`Search did not expose the product at ${href}.`);
  }

  return link;
}

beforeAll(async () => {
  Element.prototype.scrollIntoView = (): void => {};
  await translation.use(initReactI18next).init({
    lng: "en",
    fallbackLng: "en",
    resources: {
      en: { translation: englishLocale },
      fr: { translation: frenchLocale },
    },
    interpolation: { escapeValue: false },
  });
});

describe("dashboard product search keywords", () => {
  beforeEach(async () => {
    window.localStorage.clear();
    setViewportWidth(DESKTOP_WIDTH);
    goTo(`/dashboard/${PROJECT_ID}/home`);
    await translation.changeLanguage("en");
    jest.spyOn(Navigation, "navigate").mockImplementation((): void => {});
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
    window.localStorage.clear();
    setViewportWidth(ORIGINAL_WIDTH);
  });

  test.each(SEARCH_CASES)(
    "%j exposes %s at the current project's destination",
    (query: string, title: string, pageMapKey: string) => {
      render(navbar());
      openProducts();

      queryFor(query);

      const link: HTMLElement = productLink(pageMapKey);
      expect(link).toHaveTextContent(title);
      expect(link).toHaveAttribute("href", expect.stringContaining(PROJECT_ID));
      expect(link.getAttribute("href")).not.toContain(":projectId");
    },
  );

  /*
   * Cloud and App Platforms split: a platform's name finds only App
   * Platforms, and a cloud's own words only Cloud.
   */
  test.each([
    ["paas", PageMap.APP_PLATFORMS_OVERVIEW, PageMap.CLOUD_OVERVIEW],
    ["fargate", PageMap.APP_PLATFORMS_OVERVIEW, PageMap.CLOUD_OVERVIEW],
    ["cloud run", PageMap.APP_PLATFORMS_OVERVIEW, PageMap.CLOUD_OVERVIEW],
    ["ec2", PageMap.CLOUD_OVERVIEW, PageMap.APP_PLATFORMS_OVERVIEW],
    ["cloud accounts", PageMap.CLOUD_OVERVIEW, PageMap.APP_PLATFORMS_OVERVIEW],
  ])(
    "%j finds its own product and not the other",
    (query: string, found: string, notFound: string) => {
      render(navbar());
      openProducts();

      queryFor(query);

      expect(productLink(found)).toBeVisible();
      const otherHref: string = routeFor(notFound);
      expect(
        within(screen.getByRole("listbox"))
          .queryAllByRole("link")
          .map((link: HTMLElement): string | null => {
            return link.getAttribute("href");
          }),
      ).not.toContain(otherHref);
    },
  );

  test.each([
    ["  rUm  ", "Real User Monitoring", PageMap.RUM_APPLICATIONS],
    [" K8S ", "Kubernetes", PageMap.KUBERNETES_CLUSTERS],
  ])(
    "%j narrows the real catalog to %s and opens it with Enter",
    (query: string, title: string, pageMapKey: string) => {
      render(navbar());
      openProducts();

      queryFor(query);

      expect(screen.getAllByRole("option")).toHaveLength(1);
      expect(screen.getByRole("option", { selected: true })).toHaveTextContent(
        title,
      );
      fireEvent.keyDown(screen.getByRole("combobox"), { key: "Enter" });

      expect(Navigation.navigate).toHaveBeenCalledWith(
        new Route(routeFor(pageMapKey)),
      );
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    },
  );

  test("a keyword result can be clicked and appears in recently visited products", () => {
    render(navbar());
    openProducts();
    queryFor("k8s");

    fireEvent.click(productLink(PageMap.KUBERNETES_CLUSTERS));

    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(Navigation.navigate).toHaveBeenCalledWith(
      new Route(routeFor(PageMap.KUBERNETES_CLUSTERS)),
    );

    openProducts();

    expect(screen.getByRole("combobox")).toHaveValue("");
    expect(
      screen.getByRole("heading", { name: "Recently visited" }),
    ).toBeVisible();
    expect(screen.getAllByRole("option")[0]).toHaveTextContent("Kubernetes");
  });

  test("a project switch refreshes keyword results to the newly selected project", () => {
    const { rerender } = render(navbar());
    openProducts();
    queryFor("k8s");
    expect(productLink(PageMap.KUBERNETES_CLUSTERS)).toHaveAttribute(
      "href",
      expect.stringContaining(PROJECT_ID),
    );

    goTo(`/dashboard/${OTHER_PROJECT_ID}/home`);
    rerender(navbar());

    expect(screen.getByRole("combobox")).toHaveValue("k8s");
    const link: HTMLElement = productLink(PageMap.KUBERNETES_CLUSTERS);
    expect(link).toHaveAttribute(
      "href",
      expect.stringContaining(OTHER_PROJECT_ID),
    );
    expect(link.getAttribute("href")).not.toContain(PROJECT_ID);

    fireEvent.click(link);
    expect(Navigation.navigate).toHaveBeenCalledWith(
      new Route(routeFor(PageMap.KUBERNETES_CLUSTERS)),
    );
  });

  test("aliases survive a language switch while visible titles are translated", async () => {
    render(navbar());
    openProducts();
    queryFor("frontend");
    expect(productLink(PageMap.RUM_APPLICATIONS)).toHaveTextContent(
      "Real User Monitoring",
    );

    await act(async () => {
      await translation.changeLanguage("fr");
    });

    expect(screen.getByRole("combobox")).toHaveValue("frontend");
    expect(productLink(PageMap.RUM_APPLICATIONS)).toHaveTextContent(
      "Surveillance des utilisateurs réels",
    );
    expect(screen.queryByText("Real User Monitoring")).not.toBeInTheDocument();

    queryFor("utilisateurs réels");
    expect(productLink(PageMap.RUM_APPLICATIONS)).toHaveTextContent(
      "Surveillance des utilisateurs réels",
    );

    queryFor("k8s");
    expect(productLink(PageMap.KUBERNETES_CLUSTERS)).toHaveTextContent(
      "Kubernetes",
    );
  });

  test("unrecognized text shows the dashboard's empty state and clearing restores the catalog", () => {
    render(navbar());
    openProducts();
    const initialCount: number = screen.getAllByRole("option").length;

    queryFor("no-such-product-12345");

    expect(screen.getByText("No products found.")).toBeVisible();
    expect(screen.queryAllByRole("option")).toHaveLength(0);

    fireEvent.click(screen.getByRole("button", { name: "Clear search" }));

    expect(screen.getByRole("combobox")).toHaveFocus();
    expect(screen.getAllByRole("option")).toHaveLength(initialCount);

    /*
     * The menu is back on Essentials, with every other section folded to one
     * line: the products the search found are one click away.
     */
    for (const section of ["Resources", "Infrastructure"]) {
      const toggle: HTMLElement = screen.getByRole("button", { name: section });
      expect(toggle).toHaveAttribute("aria-expanded", "false");
      fireEvent.click(toggle);
    }
    expect(productLink(PageMap.RUM_APPLICATIONS)).toBeVisible();
    expect(productLink(PageMap.KUBERNETES_CLUSTERS)).toBeVisible();
  });

  test("the real catalog opens on Essentials, and every search case is in a folded section or Essentials", () => {
    render(navbar());
    openProducts();

    const essentials: Array<string> = screen
      .getAllByRole("option")
      .map((option: HTMLElement): string => {
        return option.querySelector("span.truncate")?.textContent ?? "";
      });
    expect(essentials).toEqual([
      "Monitors",
      "Incidents",
      "Alerts",
      "On-Call",
      "Status Pages",
      "Scheduled Maintenance",
      "SLOs",
    ]);

    /*
     * Every product a search case above finds is either on screen in
     * Essentials or behind one of the folded lines, which names it.
     */
    const foldedLines: Array<string> = screen
      .getAllByRole("button")
      .filter((button: HTMLElement): boolean => {
        return button.getAttribute("aria-expanded") === "false";
      })
      .map((button: HTMLElement): string => {
        return (
          document.getElementById(button.getAttribute("aria-describedby")!)
            ?.textContent ?? ""
        );
      });
    for (const [, title] of SEARCH_CASES) {
      expect(
        essentials.includes(title) ||
          foldedLines.some((line: string): boolean => {
            return line.includes(title);
          }),
      ).toBe(true);
    }
  });
});
