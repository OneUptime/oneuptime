import { getAppPlatformsPageContent } from "../Utils/AppPlatforms";
import { getCloudRecommendedMonitorsContent } from "../Utils/CloudRecommendedMonitors";
import { getDatabasesPageContent } from "../Utils/Databases";
import { getQueuesPageContent } from "../Utils/Queues";
import {
  VIEWS_ROOT,
  gluedClassText,
  renderView,
  seoFor,
} from "./Helpers/TailwindPages";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import { JSDOM } from "jsdom";
import path from "path";

/*
 * Every product marketing page shows the real OneUptime product in its hero,
 * drawn in HTML from Views/Partials/home-mocks/ on the shared stage rather
 * than generic traffic-light wireframes or stale screenshots.
 */

interface ProductHeroCase {
  slug: string;
  template: string;
  heroId: string;
  mockPartial: string;
  usesDashboardTopBar: boolean;
  extraLocals?: () => Record<string, unknown>;
}

const PRODUCT_HERO_CASES: Array<ProductHeroCase> = [
  {
    slug: "kubernetes",
    template: "kubernetes.ejs",
    heroId: "kubernetes-hero-section",
    mockPartial: "mock-kubernetes",
    usesDashboardTopBar: true,
  },
  {
    slug: "openshift",
    template: "openshift.ejs",
    heroId: "openshift-hero-section",
    mockPartial: "mock-openshift",
    usesDashboardTopBar: true,
  },
  {
    slug: "host",
    template: "host.ejs",
    heroId: "host-hero-section",
    mockPartial: "mock-host",
    usesDashboardTopBar: true,
  },
  {
    slug: "docker",
    template: "docker.ejs",
    heroId: "docker-hero-section",
    mockPartial: "mock-docker",
    usesDashboardTopBar: true,
  },
  {
    slug: "podman",
    template: "podman.ejs",
    heroId: "podman-hero-section",
    mockPartial: "mock-podman",
    usesDashboardTopBar: true,
  },
  {
    slug: "docker-swarm",
    template: "docker-swarm.ejs",
    heroId: "docker-swarm-hero-section",
    mockPartial: "mock-docker-swarm",
    usesDashboardTopBar: true,
  },
  {
    slug: "proxmox",
    template: "proxmox.ejs",
    heroId: "proxmox-hero-section",
    mockPartial: "mock-proxmox",
    usesDashboardTopBar: true,
  },
  {
    slug: "vmware",
    template: "vmware.ejs",
    heroId: "vmware-hero-section",
    mockPartial: "mock-vmware",
    usesDashboardTopBar: true,
  },
  {
    slug: "xcp-ng",
    template: "xcp-ng.ejs",
    heroId: "xcp-ng-hero-section",
    mockPartial: "mock-xcp-ng",
    usesDashboardTopBar: true,
  },
  {
    slug: "openstack",
    template: "openstack.ejs",
    heroId: "openstack-hero-section",
    mockPartial: "mock-openstack",
    usesDashboardTopBar: true,
  },
  {
    slug: "ceph",
    template: "ceph.ejs",
    heroId: "ceph-hero-section",
    mockPartial: "mock-ceph",
    usesDashboardTopBar: true,
  },
  {
    slug: "storage-arrays",
    template: "storage-arrays.ejs",
    heroId: "storage-arrays-hero-section",
    mockPartial: "mock-storage-arrays",
    usesDashboardTopBar: true,
  },
  {
    slug: "iot",
    template: "iot.ejs",
    heroId: "iot-hero-section",
    mockPartial: "mock-iot",
    usesDashboardTopBar: true,
  },
  {
    slug: "network-monitoring",
    template: "network-monitoring.ejs",
    heroId: "network-hero-section",
    mockPartial: "mock-network-monitoring",
    usesDashboardTopBar: true,
  },
  {
    slug: "cloud",
    template: "cloud.ejs",
    heroId: "cloud-hero-section",
    mockPartial: "mock-cloud",
    usesDashboardTopBar: true,
    extraLocals: (): Record<string, unknown> => {
      return {
        cloudRecommendedMonitors: getCloudRecommendedMonitorsContent(),
      };
    },
  },
  {
    slug: "app-platforms",
    template: "app-platforms.ejs",
    heroId: "app-platforms-hero-section",
    mockPartial: "mock-app-platforms",
    usesDashboardTopBar: true,
    extraLocals: (): Record<string, unknown> => {
      return { appPlatforms: getAppPlatformsPageContent() };
    },
  },
  {
    slug: "serverless",
    template: "serverless.ejs",
    heroId: "serverless-hero-section",
    mockPartial: "mock-serverless",
    usesDashboardTopBar: true,
  },
  {
    slug: "topology",
    template: "topology.ejs",
    heroId: "topo-hero-section",
    mockPartial: "mock-topology",
    usesDashboardTopBar: true,
  },
  {
    slug: "databases",
    template: "databases.ejs",
    heroId: "databases-hero-section",
    mockPartial: "mock-databases",
    usesDashboardTopBar: true,
    extraLocals: (): Record<string, unknown> => {
      return { databases: getDatabasesPageContent() };
    },
  },
  {
    slug: "queues",
    template: "queues.ejs",
    heroId: "queues-hero-section",
    mockPartial: "mock-queues",
    usesDashboardTopBar: true,
    extraLocals: (): Record<string, unknown> => {
      return { queues: getQueuesPageContent() };
    },
  },
  {
    slug: "services",
    template: "services.ejs",
    heroId: "services-hero-section",
    mockPartial: "mock-services",
    usesDashboardTopBar: true,
  },
  {
    slug: "observability",
    template: "observability.ejs",
    heroId: "obs-hero-section",
    mockPartial: "mock-observability",
    usesDashboardTopBar: true,
  },
  {
    slug: "logs-management",
    template: "logs-management.ejs",
    heroId: "logs-hero-section",
    mockPartial: "mock-logs",
    usesDashboardTopBar: true,
  },
  {
    slug: "metrics",
    template: "metrics.ejs",
    heroId: "metrics-hero-section",
    mockPartial: "mock-metrics",
    usesDashboardTopBar: true,
  },
  {
    slug: "traces",
    template: "traces.ejs",
    heroId: "traces-hero-section",
    mockPartial: "mock-diagnose",
    usesDashboardTopBar: true,
  },
  {
    slug: "profiles",
    template: "profiles.ejs",
    heroId: "profiles-hero-section",
    mockPartial: "mock-profiles",
    usesDashboardTopBar: true,
  },
  {
    slug: "exceptions",
    template: "exceptions.ejs",
    heroId: "exceptions-hero-section",
    mockPartial: "mock-exceptions",
    usesDashboardTopBar: true,
  },
  {
    slug: "rum",
    template: "rum.ejs",
    heroId: "rum-hero-section",
    mockPartial: "mock-rum",
    usesDashboardTopBar: true,
  },
  {
    slug: "dashboards",
    template: "dashboards.ejs",
    heroId: "dashboards-hero-section",
    mockPartial: "mock-dashboards",
    usesDashboardTopBar: true,
  },
  {
    slug: "ai-observability",
    template: "ai-observability.ejs",
    heroId: "ai-hero-section",
    mockPartial: "mock-ai-observability",
    usesDashboardTopBar: true,
  },
  {
    slug: "data-observability",
    template: "data-observability.ejs",
    heroId: "data-observability-hero-section",
    mockPartial: "mock-data-observability",
    usesDashboardTopBar: true,
  },
  {
    slug: "data-security",
    template: "data-security.ejs",
    heroId: "data-security-hero-section",
    mockPartial: "mock-data-security",
    usesDashboardTopBar: true,
  },
  {
    slug: "security-events",
    template: "security-events.ejs",
    heroId: "sec-hero-section",
    mockPartial: "mock-security-events",
    usesDashboardTopBar: true,
  },
  {
    slug: "monitoring",
    template: "monitoring.ejs",
    heroId: "monitoring-hero-section",
    mockPartial: "mock-detect",
    usesDashboardTopBar: true,
  },
  {
    slug: "incident-management",
    template: "incident-management.ejs",
    heroId: "incident-hero-section",
    mockPartial: "mock-respond",
    usesDashboardTopBar: true,
  },
  {
    slug: "on-call",
    template: "on-call.ejs",
    heroId: "oncall-hero-section",
    mockPartial: "mock-oncall",
    usesDashboardTopBar: true,
  },
  {
    slug: "status-page",
    template: "status-page.ejs",
    heroId: "status-page-hero-section",
    mockPartial: "mock-communicate",
    usesDashboardTopBar: false,
  },
  {
    slug: "scheduled-maintenance",
    template: "scheduled-maintenance.ejs",
    heroId: "maintenance-hero-section",
    mockPartial: "mock-scheduled-maintenance",
    usesDashboardTopBar: true,
  },
  {
    slug: "workflows",
    template: "workflows.ejs",
    heroId: "workflows-hero-section",
    mockPartial: "mock-workflows",
    usesDashboardTopBar: true,
  },
  {
    slug: "runbooks",
    template: "runbooks.ejs",
    heroId: "runbooks-hero-section",
    mockPartial: "mock-runbooks",
    usesDashboardTopBar: true,
  },
  {
    slug: "ai-agent",
    template: "ai-agent.ejs",
    heroId: "ai-agent-hero-section",
    mockPartial: "mock-ai-agent",
    usesDashboardTopBar: true,
  },
];

const MOCKS_ROOT: string = path.join(VIEWS_ROOT, "Partials", "home-mocks");

describe("product marketing page hero mocks", () => {
  test("covers every routed /product/* page", () => {
    const routesSource: string = fs.readFileSync(
      path.join(__dirname, "..", "Routes.ts"),
      "utf8",
    );
    const renderedProductSlugs: Array<string> = Array.from(
      routesSource.matchAll(
        /app\.get\(\s*"\/product\/([a-z0-9-]+)"[\s\S]*?res\.render\(/g,
      ),
    )
      .map((match: RegExpMatchArray): string => {
        return match[1]!;
      })
      .sort();

    const coveredSlugs: Array<string> = PRODUCT_HERO_CASES.map(
      (entry: ProductHeroCase): string => {
        return entry.slug;
      },
    ).sort();

    expect(coveredSlugs).toEqual(renderedProductSlugs);
  });

  test.each(PRODUCT_HERO_CASES)(
    "$slug uses its real HTML product mock on the shared stage with zero guardrail violations",
    async (entry: ProductHeroCase) => {
      const viewSource: string = fs.readFileSync(
        path.join(VIEWS_ROOT, entry.template),
        "utf8",
      );
      const mockFilePath: string = path.join(
        MOCKS_ROOT,
        `${entry.mockPartial}.ejs`,
      );
      const mockSource: string = fs.readFileSync(mockFilePath, "utf8");

      // The page includes its dedicated home-mocks partial on the shared stage.
      expect(viewSource).toContain(
        `include('./Partials/home-mocks/${entry.mockPartial}'`,
      );
      expect(viewSource).toContain("rounded-[1.75rem]");

      // The mock partial obeys every static guardrail.
      expect(gluedClassText(mockSource)).toEqual([]);
      expect(mockSource).not.toMatch(/<a\b/i);
      expect(mockSource).not.toMatch(/<img\b/i);
      expect(mockSource).not.toMatch(/<use\b/i);
      expect(mockSource).not.toMatch(
        /bg-red-400[\s\S]{0,120}bg-yellow-400[\s\S]{0,120}bg-green-400/,
      );

      if (entry.usesDashboardTopBar) {
        expect(mockSource).toContain("include('./app-topbar'");
      }

      // Render the real page and verify the hero DOM.
      const html: string = await renderView(entry.template, {
        enableGoogleTagManager: false,
        seo: seoFor(`/product/${entry.slug}`),
        ...(entry.extraLocals ? entry.extraLocals() : {}),
      });
      const dom: JSDOM = new JSDOM(html);
      const hero: Element | null = dom.window.document.getElementById(
        entry.heroId,
      );

      expect(hero).not.toBeNull();
      expect(hero!.querySelectorAll("img")).toHaveLength(0);

      const mockImg: Element | null = hero!.querySelector('[role="img"]');
      expect(mockImg).not.toBeNull();
      expect(
        (mockImg!.getAttribute("aria-label") || "").trim().length,
      ).toBeGreaterThan(20);

      if (entry.usesDashboardTopBar) {
        expect(hero!.textContent).toContain("OneUptime");
        expect(hero!.textContent).toContain("Acme Commerce");
        expect(hero!.textContent).toContain("Project");
      }

      dom.window.close();
    },
  );
});
