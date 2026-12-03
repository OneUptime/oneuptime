import {
  MARKETING_PAGES,
  MarketingPage,
  VIEWS_ROOT,
  renderMarketingPage,
} from "./Helpers/TailwindPages";
import { beforeAll, describe, expect, test } from "@jest/globals";
import fs from "fs";
import { JSDOM } from "jsdom";
import path from "path";

/*
 * How the marketing site's images load.
 *
 * The homepage's hero has no image: the largest thing it paints on a phone
 * is text (the description under the headline), so its LCP is held up by
 * what blocks rendering - the stylesheet, the HTML - not by an image. The one
 * image above the fold on every page is the nav's logo, fetched first
 * (fetchpriority="high") and given a box in its own proportions, so nothing
 * moves when it arrives. Everything below the fold waits until it is near
 * the viewport (loading="lazy") and decodes off the main thread
 * (decoding="async"), with a width and height that reserve its box.
 *
 * But for the customer logos under the hero. They drift past on the
 * compositor, which draws no new frame on the page itself, and a lazy image
 * only asks whether it is near the screen when the page draws one - so a logo
 * that slid in while the visitor sat still was never fetched. They load with
 * the page instead, after everything else (fetchpriority="low").
 */

const STATIC_IMG: string = path.join(__dirname, "..", "Static", "img");

const svgRatio: (file: string) => number = (file: string): number => {
  const svg: Element = new JSDOM(
    fs.readFileSync(path.join(STATIC_IMG, file), "utf8"),
    { contentType: "image/svg+xml" },
  ).window.document.documentElement;

  return Number(svg.getAttribute("width")) / Number(svg.getAttribute("height"));
};

// A PNG's size, from its IHDR chunk: width and height at bytes 16 and 20.
const pngRatio: (file: string) => number = (file: string): number => {
  const png: Buffer = fs.readFileSync(path.join(STATIC_IMG, file));

  expect(png.toString("ascii", 12, 16)).toBe("IHDR");
  return png.readUInt32BE(16) / png.readUInt32BE(20);
};

const attributeRatio: (image: Element) => number = (image: Element): number => {
  return (
    Number(image.getAttribute("width")) / Number(image.getAttribute("height"))
  );
};

describe("the homepage", () => {
  let document: Document;

  beforeAll(async () => {
    const homepage: MarketingPage = MARKETING_PAGES.find(
      (page: MarketingPage): boolean => {
        return page.template === "index.ejs";
      },
    )!;

    document = new JSDOM(await renderMarketingPage(homepage)).window.document;
  }, 600000);

  test("has no image in its hero: what it paints largest is text", () => {
    const hero: Element = document.getElementById("hero-section")!;

    expect(hero).not.toBeNull();
    expect(hero.querySelectorAll("img, picture, video")).toHaveLength(0);
    expect(hero.querySelector("h1")!.textContent!.trim()).toBe(
      "AI-native observability.",
    );
  });

  test("fetches the nav's logo first, and only that", () => {
    const urgent: Array<Element> = Array.from(
      document.querySelectorAll("img[fetchpriority='high']"),
    );

    expect(urgent).toHaveLength(1);
    expect(urgent[0]!.getAttribute("src")).toBe("/img/3-transparent.svg");
    expect(urgent[0]!.closest("header")).not.toBeNull();
    expect(urgent[0]!.hasAttribute("loading")).toBe(false);
  });

  test("gives both nav logos a box in the logo's own proportions", () => {
    const logos: Array<Element> = Array.from(
      document.querySelectorAll("header img[src='/img/3-transparent.svg']"),
    );

    expect(logos).toHaveLength(2);

    for (const logo of logos) {
      // h-8 w-auto: the width follows these until the file arrives, then the file.
      expect(attributeRatio(logo)).toBeCloseTo(
        svgRatio("3-transparent.svg"),
        5,
      );
    }
  });

  test("leaves every other image below the nav to load near the viewport, in a reserved box", () => {
    const later: Array<Element> = Array.from(
      document.querySelectorAll("img"),
    ).filter((image: Element): boolean => {
      return (
        image.closest("header") === null &&
        !image.classList.contains("customer-logo")
      );
    });

    // The footer's logo.
    expect(later.length).toBeGreaterThan(0);

    const eager: Array<string> = later
      .filter((image: Element): boolean => {
        return (
          image.getAttribute("loading") !== "lazy" ||
          image.getAttribute("decoding") !== "async" ||
          !image.getAttribute("width") ||
          !image.getAttribute("height")
        );
      })
      .map((image: Element): string => {
        return image.outerHTML;
      });

    expect(eager).toEqual([]);
  });

  test("loads the drifting customer logos with the page, after everything else, in a reserved box", () => {
    const logos: Array<Element> = Array.from(
      document.querySelectorAll("img.customer-logo"),
    );

    // Two rows of sixteen, each drawn twice to loop.
    expect(logos).toHaveLength(64);

    const unlike: Array<string> = logos
      .filter((image: Element): boolean => {
        return (
          image.getAttribute("loading") !== "eager" ||
          image.getAttribute("fetchpriority") !== "low" ||
          image.getAttribute("decoding") !== "async" ||
          !image.getAttribute("width") ||
          !image.getAttribute("height")
        );
      })
      .map((image: Element): string => {
        return image.outerHTML;
      });

    expect(unlike).toEqual([]);
  });

  test("gives the footer's logo a box in its own proportions", () => {
    const logo: Element = document.querySelector(
      "footer img[src='/img/4-gray.svg']",
    )!;

    expect(logo).not.toBeNull();
    expect(attributeRatio(logo)).toBeCloseTo(svgRatio("4-gray.svg"), 5);
  });
});

describe("images below the fold elsewhere", () => {
  const source: (template: string) => string = (template: string): string => {
    return fs.readFileSync(path.join(VIEWS_ROOT, template), "utf8");
  };

  const imagesIn: (template: string, src: string) => Array<Element> = (
    template: string,
    src: string,
  ): Array<Element> => {
    // Only the <img> tags themselves; the templates' EJS is left as text.
    const tags: Array<string> = (
      source(template).match(/<img\b[^>]*>/g) || []
    ).filter((tag: string): boolean => {
      return tag.includes(`src="${src}"`);
    });

    return tags.map((tag: string): Element => {
      return new JSDOM(tag).window.document.querySelector("img")!;
    });
  };

  test("the solution and industry pages draw OneUptime AI, with no screenshot to load", () => {
    // Partials/copilot.ejs is the homepage's AI section, whose investigation is drawn in HTML.
    expect(source(path.join("Partials", "copilot.ejs"))).toContain(
      "include('./home-ai')",
    );
    expect(source(path.join("Partials", "home-ai.ejs"))).not.toMatch(/<img\b/);
    expect(
      source(path.join("Partials", "home-mocks", "mock-autofix.ejs")),
    ).not.toMatch(/<img\b/);
  });

  test.each([
    "dashboards.ejs",
    "exceptions.ejs",
    "incident-management.ejs",
    "monitoring.ejs",
    "on-call.ejs",
    "status-page.ejs",
    "traces.ejs",
    "workflows.ejs",
  ])("the chat demo's avatar on %s", (template: string) => {
    /*
     * The one in the page's markup; the smaller ones are written by its
     * script as the demo plays.
     */
    const avatars: Array<Element> = imagesIn(
      template,
      "/img/OneUptimePNG/1-80.png",
    ).filter((image: Element): boolean => {
      return (image.getAttribute("class") || "").includes("w-10 h-10");
    });

    expect(avatars).toHaveLength(1);
    expect(avatars[0]!.getAttribute("width")).toBe("40");
    expect(avatars[0]!.getAttribute("height")).toBe("40");
    expect(avatars[0]!.getAttribute("loading")).toBe("lazy");
    expect(avatars[0]!.getAttribute("decoding")).toBe("async");
    expect(pngRatio(path.join("OneUptimePNG", "1-80.png"))).toBe(1);
  });

  test("the comparison page's pricing panel logo", () => {
    const [logo] = imagesIn(
      "product-compare.ejs",
      "/img/OneUptimePNG/2-56.png",
    ).filter((image: Element): boolean => {
      return image.getAttribute("loading") === "lazy";
    });

    expect(logo).toBeDefined();
    expect(logo!.getAttribute("decoding")).toBe("async");
    // The one at the top of the page is not lazy.
    expect(
      imagesIn("product-compare.ejs", "/img/OneUptimePNG/2-56.png").filter(
        (image: Element): boolean => {
          return !image.hasAttribute("loading");
        },
      ),
    ).toHaveLength(1);
  });

  /*
   * The comparison index and pages used to load a colour logo image per
   * tool. Their marks are inline now (the integrations' mark partial, in the
   * page's grey): nothing to load, so nothing to lazy-load.
   */
  test("the comparisons load no tool's logo as an image", () => {
    for (const view of ["compare-index.ejs", "product-compare.ejs"]) {
      const text: string = source(view);

      expect([view, text.includes("iconUrl")]).toEqual([view, false]);
      expect([
        view,
        text.includes("include('Partials/integrations/mark'"),
      ]).toEqual([view, true]);
    }
    expect(source("Partials/integrations/mark.ejs")).not.toContain("<img");
  });
});

describe("the OneUptime marks drawn at icon size (#12403)", () => {
  /*
   * The marks are 1500 px squares (Static/img/OneUptimePNG/1.png and 2.png),
   * kept for what links to them from outside: the RSS feed, the blog's
   * structured data, emails. A page that draws one at 20-40 px takes a copy
   * twice that size instead, a few KB rather than 44 KB, and a bitmap of
   * 25 KB to decode rather than 9 MB.
   */
  const MARKS: string = "/img/OneUptimePNG/";
  const ORIGINAL: RegExp = /^\/img\/OneUptimePNG\/\d\.png$/;

  interface DrawnMark {
    view: string;
    src: string;
    // CSS pixels: the width attribute, or else the Tailwind w-N class.
    size: number;
  }

  const viewFiles: (directory: string) => Array<string> = (
    directory: string,
  ): Array<string> => {
    return fs
      .readdirSync(directory, { withFileTypes: true })
      .flatMap((entry: fs.Dirent): Array<string> => {
        const full: string = path.join(directory, entry.name);

        if (entry.isDirectory()) {
          return viewFiles(full);
        }

        return entry.name.endsWith(".ejs") ? [full] : [];
      });
  };

  // Every <img> of a mark in every view, its scripts' template strings included.
  const drawnMarks: () => Array<DrawnMark> = (): Array<DrawnMark> => {
    return viewFiles(VIEWS_ROOT).flatMap((file: string): Array<DrawnMark> => {
      const tags: Array<string> =
        fs.readFileSync(file, "utf8").match(/<img\b[^>]*>/g) || [];

      return tags
        .filter((tag: string): boolean => {
          return tag.includes(`src="${MARKS}`);
        })
        .map((tag: string): DrawnMark => {
          const src: string = tag.match(/src="([^"]+)"/)![1]!;
          const width: RegExpMatchArray | null = tag.match(/\bwidth="(\d+)"/);
          const widthClass: RegExpMatchArray | null = tag.match(
            /class="[^"]*\bw-(\d+)\b/,
          );

          return {
            view: path.relative(VIEWS_ROOT, file),
            src,
            size: width
              ? Number(width[1])
              : widthClass
                ? Number(widthClass[1]) * 4
                : NaN,
          };
        });
    });
  };

  test("no view draws a 1500 px original", () => {
    const marks: Array<DrawnMark> = drawnMarks();

    // The chat demos on eight product pages, and the comparison pages' logo.
    expect(marks.length).toBeGreaterThanOrEqual(26);
    expect(
      marks.filter((mark: DrawnMark): boolean => {
        return ORIGINAL.test(mark.src);
      }),
    ).toEqual([]);
  });

  test("each copy is twice the largest size a view draws it at, and a few KB", () => {
    const largest: Map<string, number> = new Map<string, number>();

    for (const mark of drawnMarks()) {
      expect([mark.view, mark.src, Number.isFinite(mark.size)]).toEqual([
        mark.view,
        mark.src,
        true,
      ]);
      largest.set(mark.src, Math.max(largest.get(mark.src) || 0, mark.size));
    }

    expect([...largest.keys()].sort()).toEqual([
      "/img/OneUptimePNG/1-80.png",
      "/img/OneUptimePNG/2-56.png",
    ]);

    for (const [src, size] of largest) {
      const file: string = path.join(STATIC_IMG, src.replace("/img/", ""));
      const png: Buffer = fs.readFileSync(file);

      expect(png.toString("ascii", 12, 16)).toBe("IHDR");
      // Sharp on a screen of twice the density, and no larger.
      expect([src, png.readUInt32BE(16), png.readUInt32BE(20)]).toEqual([
        src,
        2 * size,
        2 * size,
      ]);
      expect(png.length).toBeLessThan(4 * 1024);
    }
  });

  test("the originals stay, for what links to them from outside", () => {
    for (const original of ["1.png", "2.png"]) {
      expect(pngRatio(path.join("OneUptimePNG", original))).toBe(1);
    }
  });
});
