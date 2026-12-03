import { beforeAll, describe, expect, test } from "@jest/globals";
import fs from "fs";
import { JSDOM } from "jsdom";
import path from "path";
import MonitorType, {
  MonitorTypeHelper,
} from "Common/Types/Monitor/MonitorType";
import { ToolImportCatalog } from "Common/Types/ToolImport/ToolImportCatalog";
import ToolImportSource from "Common/Types/ToolImport/ToolImportSource";
import ProductCompare, {
  CapabilityScorecardItem,
  Category,
  Item,
  Product,
  getProductCompareSlugs,
} from "../Utils/ProductCompare";
import {
  CompareExperience,
  CompareImporter,
  CompareImportPreviewRow,
  CompareMonitorTypeGroup,
  CompareStackExample,
  CompareStackLayer,
  CompareSwitchRoute,
  CompareTourStep,
  STACK_JOB_COUNT,
} from "../Utils/ProductCompareExperience";
import {
  ProductComparePageLocals,
  UNLIMITED_PLANS_NOTE,
  getProductComparePageLocals,
  getUnlimitedPlansNote,
} from "../Utils/ProductComparePage";
import { renderView, seoFor } from "./Helpers/TailwindPages";

/*
 * Everything on a /compare/<tool> page beyond the tool's own profile: the
 * outage tour, the stack the tool needs around it, how a team switches, the
 * keep / gain summary of the matrix and the monitor catalog
 * (Utils/ProductCompareExperience.ts). What it says about OneUptime is read
 * from the product (the import catalog, the monitor picker), and what it
 * says about the other tool from that tool's profile, so these tests pin the
 * joins, not the copy.
 */

const slugs: Array<string> = getProductCompareSlugs();
const MOCKS_ROOT: string = path.join(
  __dirname,
  "..",
  "Views",
  "Partials",
  "home-mocks",
);

const squash: (text: string) => string = (text: string): string => {
  return text.toLowerCase().replace(/\s+/g, "");
};

const experienceOf: (slug: string) => CompareExperience = (
  slug: string,
): CompareExperience => {
  return getProductComparePageLocals(slug)!.compareExperience;
};

// The tools OneUptime imports from (Project Settings > Advanced > Import from another tool).
const IMPORTER_OF: Record<string, ToolImportSource> = {
  pagerduty: ToolImportSource.PagerDuty,
  opsgenie: ToolImportSource.OpsGenie,
  "incident.io": ToolImportSource.IncidentIo,
  "statuspage.io": ToolImportSource.AtlassianStatuspage,
  pingdom: ToolImportSource.Pingdom,
  "better-uptime": ToolImportSource.BetterStack,
  "uptime-robot": ToolImportSource.UptimeRobot,
  grafana: ToolImportSource.GrafanaOnCall,
  splunk: ToolImportSource.SplunkOnCall,
};

const TOUR_ORDER: Array<string> = [
  "detect",
  "oncall",
  "respond",
  "diagnose",
  "communicate",
];

const FIRST_TOUR_STEP: Record<string, string> = {
  "incident-response": "oncall",
  observability: "diagnose",
  "uptime-monitoring": "detect",
  "status-pages": "communicate",
};

describe("the page locals", () => {
  test("every comparison has them, and an unknown or inherited slug has none", () => {
    for (const slug of slugs) {
      const locals: ProductComparePageLocals | null =
        getProductComparePageLocals(slug);

      expect(locals).not.toBeNull();
      expect(locals!.productSlug).toBe(slug);
      expect(locals!.productConfig).toBe(ProductCompare(slug));
      expect(locals!.relatedComparisons.length).toBeGreaterThan(0);
      expect(locals!.allComparisonGroups.length).toBeGreaterThan(0);
    }

    expect(getProductComparePageLocals("not-a-tool")).toBeNull();
    expect(getProductComparePageLocals("constructor")).toBeNull();
  });
});

describe("the outage tour", () => {
  test.each(slugs)(
    "%s: five screens in outage order, each with its mock and its checklist",
    (slug: string) => {
      const tour: Array<CompareTourStep> = experienceOf(slug).tour;

      expect(
        tour.map((step: CompareTourStep) => {
          return step.id;
        }),
      ).toEqual(TOUR_ORDER);

      for (const step of tour) {
        expect(fs.existsSync(path.join(MOCKS_ROOT, `${step.mock}.ejs`))).toBe(
          true,
        );
        expect(step.included.length).toBeGreaterThan(0);
        expect(`${step.title} ${step.copy} ${step.contrast}`).not.toContain(
          "{name}",
        );
        // The address bar: the dashboard, or the customer's own status page.
        expect(step.url.trim().length).toBeGreaterThan(0);
        expect(step.url).not.toMatch(/^https?:\/\//);
      }
    },
  );

  test.each(slugs)(
    "%s: opens on the screen that matters most to its kind of tool",
    (slug: string) => {
      const experience: CompareExperience = experienceOf(slug);

      expect(experience.initialTourStep).toBe(
        FIRST_TOUR_STEP[ProductCompare(slug).group],
      );
    },
  );
});

/*
 * The page reads a scorecard by position: its first four pillars are the
 * stack's four jobs, the fifth is AI and the sixth open source. A profile
 * that wrote them in another order would put one tool's status pages under
 * another job's name.
 */
const PILLAR_ORDER: Array<RegExp> = [
  /monitoring|synthetic|uptime|infrastructure/i,
  /on-call/i,
  /status pages/i,
  /logs|metrics|traces/i,
  /\bAI\b/,
  /air-gap/i,
];

describe("the scorecard, as the page reads it", () => {
  test.each(slugs)(
    "%s: lists its six pillars in the shared order",
    (slug: string) => {
      const pillars: Array<string> = ProductCompare(slug).scorecard.map(
        (row: CapabilityScorecardItem) => {
          return row.pillar;
        },
      );

      expect(pillars).toHaveLength(PILLAR_ORDER.length);
      PILLAR_ORDER.forEach((pattern: RegExp, index: number) => {
        expect([index, pillars[index], pattern.test(pillars[index]!)]).toEqual([
          index,
          pillars[index],
          true,
        ]);
      });
    },
  );
});

describe("the consolidated stack", () => {
  test.each(slugs)(
    "%s: one row per job, read from the tool's own scorecard",
    (slug: string) => {
      const product: Product = ProductCompare(slug);
      const layers: Array<CompareStackLayer> = experienceOf(slug).stack.layers;

      expect(STACK_JOB_COUNT).toBe(4);
      expect(layers).toHaveLength(STACK_JOB_COUNT);

      layers.forEach((layer: CompareStackLayer, index: number) => {
        expect(layer.status).toBe(product.scorecard[index]!.competitorStatus);
        expect(layer.competitorLabel).toBe(
          product.scorecard[index]!.competitorLabel,
        );
        expect(layer.oneuptimeLabel).toBe(
          product.scorecard[index]!.oneuptimeLabel,
        );
      });
    },
  );

  test.each(slugs)(
    "%s: suggests only tools that have a comparison, and never itself",
    (slug: string) => {
      for (const layer of experienceOf(slug).stack.layers) {
        for (const example of layer.examples as Array<CompareStackExample>) {
          expect(example.slug).not.toBe(slug);
          expect(slugs).toContain(example.slug);
          // The short name of the tool its link compares ("Pingdom" for "SolarWinds Pingdom").
          expect(squash(ProductCompare(example.slug).productName)).toContain(
            squash(example.name),
          );
        }
      }
    },
  );

  test.each(slugs)(
    "%s: counts one more tool for each job the tool leaves out",
    (slug: string) => {
      const experience: CompareExperience = experienceOf(slug);
      const missing: number = experience.stack.layers.filter(
        (layer: CompareStackLayer) => {
          return layer.status === "missing";
        },
      ).length;

      expect(experience.stack.companionCount).toBe(missing);
      expect(experience.stack.toolCount).toBe(missing + 1);
    },
  );
});

describe("the way over", () => {
  test.each(slugs)(
    "%s: a hero line, a headline, steps and guides that each lead somewhere new",
    (slug: string) => {
      const plan: CompareExperience["switchPlan"] =
        experienceOf(slug).switchPlan;

      expect(plan.heroChip.trim().length).toBeGreaterThan(0);
      // A chip in the hero, not a paragraph.
      expect(plan.heroChip.length).toBeLessThanOrEqual(110);
      expect(plan.headline.trim().length).toBeGreaterThan(0);
      expect(plan.intro.trim().length).toBeGreaterThan(0);
      expect(plan.steps.length).toBeGreaterThanOrEqual(3);
      expect(plan.steps.length).toBeLessThanOrEqual(6);
      expect(plan.routes.length).toBeGreaterThanOrEqual(2);

      const hrefs: Array<string> = plan.routes.map(
        (route: CompareSwitchRoute) => {
          return route.href;
        },
      );
      expect(new Set(hrefs).size).toBe(hrefs.length);

      for (const href of hrefs) {
        expect(href.startsWith("/docs/")).toBe(true);
      }

      if (plan.snippet) {
        expect(plan.snippet.code.trim().length).toBeGreaterThan(0);
        expect(plan.snippet.href.startsWith("/docs/")).toBe(true);
      }
    },
  );

  test.each(slugs)(
    "%s: shows the importer exactly when OneUptime imports from the tool",
    (slug: string) => {
      const importer: CompareImporter | undefined =
        experienceOf(slug).switchPlan.importer;
      const expected: ToolImportSource | undefined =
        Object.prototype.hasOwnProperty.call(IMPORTER_OF, slug)
          ? IMPORTER_OF[slug]
          : undefined;

      if (!expected) {
        expect(importer).toBeUndefined();
        return;
      }

      expect(importer).toBeDefined();
      expect(importer!.source).toBe(expected);
      expect(importer!.toolName).toBe(ToolImportCatalog[expected].title);
      expect(importer!.docsHref).toBe(ToolImportCatalog[expected].docsPath);
      expect(importer!.mappings.length).toBeGreaterThan(0);
      expect(importer!.preview.length).toBeGreaterThan(0);

      for (const row of importer!.preview as Array<CompareImportPreviewRow>) {
        expect(Number.isInteger(row.count)).toBe(true);
        expect(row.count).toBeGreaterThan(0);
      }

      // Its guide is one of the ways over, and the page links it.
      expect(
        experienceOf(slug).switchPlan.routes.some(
          (route: CompareSwitchRoute) => {
            return (
              route.kind === "importer" && route.href === importer!.docsHref
            );
          },
        ),
      ).toBe(true);
    },
  );
});

describe("the matrix, summed up", () => {
  test.each(slugs)(
    "%s: what a team keeps and what it gains are the rows OneUptime fills",
    (slug: string) => {
      const product: Product = ProductCompare(slug);
      const { parity, gains } = experienceOf(slug).matrixSummary;
      const kept: Array<string> = [];
      const gained: Array<string> = [];

      for (const category of product.items as Array<Category>) {
        for (const row of category.data as Array<Item>) {
          if (row.oneuptimeColumn.trim().length === 0) {
            continue;
          }
          (row.productColumn === "tick" ? kept : gained).push(row.title);
        }
      }

      expect(parity).toEqual(kept);
      expect(gains).toEqual(gained);
      // A comparison page argues for switching: OneUptime gains something.
      expect(gains.length).toBeGreaterThan(0);
    },
  );
});

describe("the monitor catalog", () => {
  test("is the product's own monitor picker, without the manual and legacy types", () => {
    const experience: CompareExperience = experienceOf(slugs[0]!);
    const titles: Array<string> = experience.monitorTypeGroups.flatMap(
      (group: CompareMonitorTypeGroup) => {
        return group.types;
      },
    );

    expect(experience.monitorTypeCount).toBe(titles.length);
    expect(new Set(titles).size).toBe(titles.length);
    expect(titles).not.toContain(
      MonitorTypeHelper.getTitle(MonitorType.Server),
    );
    expect(
      experience.monitorTypeGroups.map((group: CompareMonitorTypeGroup) => {
        return group.label;
      }),
    ).not.toContain("Other");

    for (const group of experience.monitorTypeGroups) {
      expect(group.types.length).toBeGreaterThan(0);
    }
  });
});

describe("the unlimited-plans note", () => {
  test("states the Free plan's status page limits as the pricing page lists them", () => {
    const pricing: string = fs.readFileSync(
      path.join(__dirname, "..", "Views", "pricing.ejs"),
      "utf8",
    );

    // If the Free plan's limits change, this note has to change with them.
    expect(pricing).toContain("1 Status Page");
    expect(pricing).toContain("100 Subscribers");
    expect(UNLIMITED_PLANS_NOTE).toContain(
      "one status page and 100 subscribers",
    );
  });

  test.each(slugs)(
    "%s: a page that claims unlimited pages or subscribers carries the note",
    (slug: string) => {
      const locals: ProductComparePageLocals =
        getProductComparePageLocals(slug)!;
      const claimsUnlimited: boolean = JSON.stringify(locals.productConfig)
        .toLowerCase()
        .includes("unlimited");

      expect(locals.unlimitedPlansNote).toBe(
        claimsUnlimited ? UNLIMITED_PLANS_NOTE : null,
      );
    },
  );

  test("a profile that never says unlimited has no note", () => {
    expect(
      getUnlimitedPlansNote({
        productName: "Tool",
        description: "Status pages for one team",
        items: [],
      } as unknown as Product),
    ).toBeNull();
  });
});

describe("the comparison page, as rendered", () => {
  const pages: Map<string, Document> = new Map();

  const render: (
    slug: string,
    locals: Record<string, unknown>,
  ) => Promise<Document> = async (
    slug: string,
    locals: Record<string, unknown>,
  ): Promise<Document> => {
    const html: string = await renderView("product-compare.ejs", {
      support: false,
      enableGoogleTagManager: false,
      footerCards: true,
      cta: true,
      blackLogo: false,
      requestDemoCta: false,
      onlyShowCompareTable: false,
      seo: seoFor(`/compare/${slug}`),
      ...locals,
    });

    return new JSDOM(html).window.document;
  };

  // The words a reader sees: no script, no style.
  const readableText: (document: Document) => string = (
    document: Document,
  ): string => {
    const body: HTMLElement = document.body.cloneNode(true) as HTMLElement;

    body
      .querySelectorAll("script, style, template")
      .forEach((node: Element) => {
        node.remove();
      });

    return body.textContent || "";
  };

  const pad: (n: number) => string = (n: number): string => {
    return n < 10 ? `0${n}` : String(n);
  };

  beforeAll(async () => {
    for (const slug of slugs) {
      pages.set(
        slug,
        await render(slug, {
          ...getProductComparePageLocals(slug)!,
          githubStars: "7.4k",
          githubContributors: "120",
          githubCommits: "30k",
        }),
      );
    }
  }, 180000);

  test.each(slugs)(
    "%s: no placeholder or missing value reaches the reader",
    (slug: string) => {
      const text: string = readableText(pages.get(slug)!);

      for (const leak of ["{name}", "undefined", "[object Object]", "NaN"]) {
        expect([slug, leak, text.includes(leak)]).toEqual([slug, leak, false]);
      }
    },
  );

  test.each(slugs)(
    "%s: the matrix says once that unlimited pages are a paid-plan feature",
    (slug: string) => {
      const note: string | null =
        getProductComparePageLocals(slug)!.unlimitedPlansNote;
      const footnote: Element | null = pages
        .get(slug)!
        .getElementById("matrix-footnote");

      if (note) {
        expect(footnote!.textContent!.trim()).toBe(note);
        expect(footnote!.closest("#feature-matrix")).not.toBeNull();
      } else {
        expect(footnote).toBeNull();
      }
    },
  );

  test.each(slugs)("%s: no element id is used twice", (slug: string) => {
    const seen: Map<string, number> = new Map();

    pages
      .get(slug)!
      .querySelectorAll("[id]")
      .forEach((element: Element) => {
        seen.set(element.id, (seen.get(element.id) || 0) + 1);
      });

    const repeated: Array<string> = [...seen.entries()]
      .filter(([, count]: [string, number]) => {
        return count > 1;
      })
      .map(([id]: [string, number]) => {
        return id;
      });

    expect(repeated).toEqual([]);
  });

  test.each(slugs)(
    "%s: no span or div uses aria-label or aria-labelledby without an explicit role",
    (slug: string) => {
      const offenders: Array<string> = Array.from(
        pages
          .get(slug)!
          .querySelectorAll(
            "span[aria-label], span[aria-labelledby], div[aria-label], div[aria-labelledby]",
          ),
      )
        .filter((element: Element): boolean => {
          return !element.getAttribute("role");
        })
        .map((element: Element): string => {
          return element.outerHTML.slice(0, 120);
        });

      expect(offenders).toEqual([]);
    },
  );

  test.each(slugs)(
    "%s: every section link in the sticky bar, and the hero's switch line, lands on a section of the page",
    (slug: string) => {
      const document: Document = pages.get(slug)!;
      const spyLinks: Array<Element> = Array.from(
        document.querySelectorAll("[data-spy-link]"),
      );

      expect(spyLinks.length).toBeGreaterThanOrEqual(6);

      for (const link of spyLinks) {
        const target: string = link.getAttribute("data-spy-link")!;

        expect(link.getAttribute("href")).toBe(`#${target}`);
        expect([target, document.getElementById(target) !== null]).toEqual([
          target,
          true,
        ]);
      }

      const chip: Element | null = document.getElementById(
        "compare-switch-chip",
      );

      expect(chip).not.toBeNull();
      expect(chip!.getAttribute("href")).toBe("#migration");
      expect(chip!.textContent).toContain(
        experienceOf(slug).switchPlan.heroChip,
      );
      expect(document.getElementById("migration")).not.toBeNull();
    },
  );

  test.each(slugs)(
    "%s: the tour opens on its first screen, with the counter and address to match",
    (slug: string) => {
      const document: Document = pages.get(slug)!;
      const experience: CompareExperience = experienceOf(slug);
      const index: number = experience.tour.findIndex(
        (step: CompareTourStep) => {
          return step.id === experience.initialTourStep;
        },
      );
      const selected: Array<Element> = Array.from(
        document.querySelectorAll('[data-tour-tab][aria-selected="true"]'),
      );
      const shown: Array<Element> = Array.from(
        document.querySelectorAll("[data-tour-panel]"),
      ).filter((panel: Element) => {
        return !panel.classList.contains("hidden");
      });

      expect(selected).toHaveLength(1);
      expect(selected[0]!.getAttribute("data-tour-tab")).toBe(
        experience.initialTourStep,
      );
      expect(shown).toHaveLength(1);
      expect(shown[0]!.getAttribute("data-tour-panel")).toBe(
        experience.initialTourStep,
      );
      expect(document.getElementById("tour-counter")!.textContent!.trim()).toBe(
        `${pad(index + 1)} / ${pad(experience.tour.length)}`,
      );
      expect(document.getElementById("tour-browser-url")!.textContent).toBe(
        experience.tour[index]!.url,
      );
    },
  );

  test.each(slugs)(
    "%s: the stack names each job once, with a comparison for each tool it suggests",
    (slug: string) => {
      const document: Document = pages.get(slug)!;
      const experience: CompareExperience = experienceOf(slug);

      expect(document.querySelectorAll("[data-stack-layer]")).toHaveLength(
        STACK_JOB_COUNT,
      );
      expect(
        document.getElementById("consolidation-title")!.textContent,
      ).toContain(ProductCompare(slug).productName);

      for (const layer of experience.stack.layers) {
        if (layer.status !== "missing") {
          continue;
        }
        for (const example of layer.examples) {
          expect(
            document.querySelector(
              `#consolidation a[href="/compare/${example.slug}"]`,
            ),
          ).not.toBeNull();
        }
      }
    },
  );

  test.each(slugs)(
    "%s: the stack's headline says what the tool covers, never less",
    (slug: string) => {
      const document: Document = pages.get(slug)!;
      const stack: CompareExperience["stack"] = experienceOf(slug).stack;
      const title: string = (
        document.getElementById("consolidation-title")!.textContent || ""
      ).replace(/\s+/g, " ");
      const inFull: number = stack.layers.filter((layer: CompareStackLayer) => {
        return layer.status === "core";
      }).length;

      if (stack.companionCount === stack.layers.length) {
        // A tool that covers no job is not one of the tools a team runs today.
        expect(title).toContain("covers none of the four jobs");
        expect(title).not.toContain("more tools");
        expect(
          document.getElementById("consolidation-count")!.textContent,
        ).toContain("jobs in full");
      } else if (stack.companionCount > 0) {
        expect(title).toContain(`plus ${stack.companionCount} more`);
      } else if (inFull === stack.layers.length) {
        expect(title).toContain("covers all four jobs");
        // Nothing to count: one tool against one platform says nothing.
        expect(document.getElementById("consolidation-count")).toBeNull();
      } else if (inFull > 0) {
        expect(title).toContain("of the four jobs in full");
      } else {
        expect(title).toContain("covers part of each job");
      }
    },
  );

  test.each(slugs)(
    "%s: the import preview adds up, and the config change copies as written",
    (slug: string) => {
      const document: Document = pages.get(slug)!;
      const plan: CompareExperience["switchPlan"] =
        experienceOf(slug).switchPlan;
      const mock: Element | null = document.querySelector("[data-import-mock]");

      if (plan.importer) {
        const total: number = plan.importer.preview.reduce(
          (sum: number, row: CompareImportPreviewRow) => {
            return sum + row.count;
          },
          0,
        );

        expect(mock).not.toBeNull();
        expect(mock!.querySelectorAll("[data-import-row]")).toHaveLength(
          plan.importer.preview.length,
        );
        expect(mock!.querySelector("[data-import-total]")!.textContent).toBe(
          String(total),
        );
        expect(
          document.querySelectorAll("#compare-import-mapping dt"),
        ).toHaveLength(plan.importer.mappings.length);
        expect(
          document.querySelector(
            `#compare-import-mapping a[href="${plan.importer.docsHref}"]`,
          ),
        ).not.toBeNull();
      } else {
        expect(mock).toBeNull();
      }

      const code: HTMLElement | null = document.getElementById(
        "compare-snippet-code",
      );

      if (plan.snippet) {
        expect(code).not.toBeNull();
        expect(code!.textContent).toBe(plan.snippet.code);
      } else {
        expect(code).toBeNull();
      }
    },
  );

  test.each(slugs)(
    "%s: the keep / gain summary and the monitor catalog are on the page",
    (slug: string) => {
      const document: Document = pages.get(slug)!;
      const experience: CompareExperience = experienceOf(slug);
      const summary: string =
        document.getElementById("matrix-summary")!.textContent || "";

      for (const title of [
        ...experience.matrixSummary.parity,
        ...experience.matrixSummary.gains,
      ]) {
        expect(summary).toContain(title);
      }

      expect(
        document.getElementById("monitor-catalog-title")!.textContent,
      ).toContain(`${experience.monitorTypeCount} monitor types`);
    },
  );

  test("still renders from the profile alone, without the sections that need more", async () => {
    const slug: string = "pagerduty";
    const product: Product = ProductCompare(slug);
    const locals: ProductComparePageLocals = getProductComparePageLocals(slug)!;
    const document: Document = await render(slug, {
      productConfig: product,
      productMark: locals.productMark,
    });

    expect(document.getElementById("feature-matrix")).not.toBeNull();
    expect(document.getElementById("compare-faq")).not.toBeNull();
    expect(document.getElementById("consolidation")).toBeNull();
    expect(document.getElementById("live-tour")).toBeNull();
    expect(document.getElementById("compare-switch-chip")).toBeNull();

    for (const link of Array.from(
      document.querySelectorAll("[data-spy-link]"),
    )) {
      expect(
        document.getElementById(link.getAttribute("data-spy-link")!),
      ).not.toBeNull();
    }
  }, 30000);
});
