import { describe, expect, test } from "@jest/globals";
import ejs from "ejs";
import fs from "fs";
import path from "path";
import { VendorAssetsPath } from "../../../Server/Utils/VendorAssets";

/*
 * Renders the pages, rather than reading them.
 *
 * The static scan in OfflineAssetHygiene.test.ts reads each .ejs on its own,
 * so it cannot see what an include pulls in - and every one of these pages
 * gets its <head>, and therefore all of its assets, from a partial. Rendering
 * is the only way to assert on the HTML a browser is actually handed.
 *
 * These are also the pages where the failure hurts most: an on-call engineer
 * following an acknowledge link from the alert they were just paged by, and
 * someone completing an SSO round trip. Both come out of the App/API
 * container, which is what nginx routes "/" to on every install with billing
 * off.
 */

const REPOSITORY_ROOT: string = path.resolve(__dirname, "..", "..", "..", "..");

interface Page {
  label: string;
  viewPath: string;
  variables: Record<string, unknown>;
}

/*
 * Only the elements whose URL the browser goes and fetches while building the
 * page. A <meta property="og:image"> pointing at oneuptime.com, a schema.org
 * blob, and the acknowledge button's own <a href> all name absolute URLs and
 * none of them can hang a render - the acknowledge link in particular has to
 * be absolute, because it arrives by SMS.
 */
const SUBRESOURCE_ELEMENT: RegExp =
  /<(?:script|link|img|iframe|source|embed|object|video|audio)\b[^>]*>/gi;

const SUBRESOURCE_URL_ATTRIBUTE: RegExp =
  /(?:src|href|data)\s*=\s*["'](?:https?:)?\/\/([^/"']+)/i;

/*
 * Prefetch hints cost a DNS lookup and nothing else, but they are still a hint
 * at a host this page expects to talk to, so they count. rel=canonical and
 * rel=alternate are pure metadata and do not.
 */
const METADATA_ONLY_LINK: RegExp = /rel=["'](?:canonical|alternate)["']/i;

/* @import and background-image: url(...) fetch just as hard as a <link>. */
const CSS_URL: RegExp = /url\(\s*["']?(?:https?:)?\/\/([^/"')]+)/gi;

const PAGES: Array<Page> = [
  {
    label: "on-call acknowledge",
    viewPath: path.join(
      REPOSITORY_ROOT,
      "Common",
      "Server",
      "Views",
      "AcknowledgeUserOnCallNotification.ejs",
    ),
    variables: {
      title: "Acknowledge Incident - Database is down",
      message: "Do you want to acknowledge this Incident?",
      acknowledgeText: "Acknowledge Incident",
      acknowledgeUrl: "https://oneuptime.example.com/api/ack/1",
    },
  },
  {
    label: "on-call message",
    viewPath: path.join(
      REPOSITORY_ROOT,
      "Common",
      "Server",
      "Views",
      "ViewMessage.ejs",
    ),
    variables: {
      title: "Notification Already Acknowledged",
      message: "This notification has already been acknowledged.",
      viewDetailsText: "View Incident",
      viewDetailsUrl: "https://oneuptime.example.com/dashboard/incident/1",
    },
  },
  {
    label: "SSO message",
    viewPath: path.join(
      REPOSITORY_ROOT,
      "App",
      "FeatureSet",
      "Identity",
      "Views",
      "Message.ejs",
    ),
    variables: {
      title: "Single Sign On",
      message: "You have been logged out.",
    },
  },
];

function render(page: Page, extraVariables: Record<string, unknown>): string {
  return ejs.render(
    fs.readFileSync(page.viewPath, "utf8"),
    { ...page.variables, ...extraVariables },
    { filename: page.viewPath },
  );
}

function externalHostsFetchedBy(html: string): Array<string> {
  const hosts: Set<string> = new Set<string>();

  for (const element of html.match(SUBRESOURCE_ELEMENT) || []) {
    if (METADATA_ONLY_LINK.test(element)) {
      continue;
    }

    const url: RegExpMatchArray | null = element.match(
      SUBRESOURCE_URL_ATTRIBUTE,
    );

    if (url && url[1]) {
      hosts.add(url[1]);
    }
  }

  for (const match of html.matchAll(CSS_URL)) {
    if (match[1]) {
      hosts.add(match[1]);
    }
  }

  return Array.from(hosts).sort();
}

describe("the detector these pages are checked with", () => {
  /*
   * An assertion that a page fetches nothing off-box is only worth as much as
   * the thing doing the looking. Without this, a typo in the regex would make
   * every test in this file pass on a page full of CDN tags.
   */
  test("catches the exact tags this change removed", () => {
    expect(
      externalHostsFetchedBy(
        '<script src="https://cdn.tailwindcss.com"></script>',
      ),
    ).toEqual(["cdn.tailwindcss.com"]);

    expect(
      externalHostsFetchedBy(
        '<link rel="stylesheet" href="https://cdnjs.cloudflare.com/ajax/libs/highlight.js/11.9.0/styles/vs2015.min.css">',
      ),
    ).toEqual(["cdnjs.cloudflare.com"]);

    expect(
      externalHostsFetchedBy(
        '<script src="//cdnjs.cloudflare.com/ajax/libs/highlight.js/11.9.0/highlight.min.js"></script>',
      ),
    ).toEqual(["cdnjs.cloudflare.com"]);

    expect(
      externalHostsFetchedBy(
        '<link href="https://fonts.googleapis.com/css2?family=Inter" rel="stylesheet">',
      ),
    ).toEqual(["fonts.googleapis.com"]);

    expect(
      externalHostsFetchedBy(
        "<style>@font-face { src: url('https://fonts.gstatic.com/s/inter.woff2'); }</style>",
      ),
    ).toEqual(["fonts.gstatic.com"]);
  });

  test("ignores the absolute URLs a notification page legitimately carries", () => {
    expect(
      externalHostsFetchedBy(
        '<a href="https://oneuptime.example.com/api/ack/1">Acknowledge</a>',
      ),
    ).toEqual([]);

    expect(
      externalHostsFetchedBy(
        '<meta property="og:image" content="https://oneuptime.com/img/hou-wb.svg">',
      ),
    ).toEqual([]);

    expect(
      externalHostsFetchedBy(
        '<link rel="canonical" href="https://oneuptime.com/docs">',
      ),
    ).toEqual([]);
  });

  test("does not treat a local path as an external host", () => {
    expect(
      externalHostsFetchedBy(
        '<script src="/oneuptime-assets/tailwind/tailwind-3.4.5.js"></script>',
      ),
    ).toEqual([]);
  });
});

describe("server-rendered notification pages", () => {
  for (const page of PAGES) {
    describe(page.label, () => {
      describe("with the default Response.render supplies for a self-hosted install", () => {
        test("fetches nothing from another host", () => {
          expect(
            externalHostsFetchedBy(
              render(page, { enableGoogleTagManager: false }),
            ),
          ).toEqual([]);
        });

        test("loads Tailwind from this install", () => {
          expect(render(page, { enableGoogleTagManager: false })).toContain(
            '<script src="/oneuptime-assets/tailwind/tailwind-3.4.5.js"></script>',
          );
        });

        test("carries no Google Tag Manager snippet", () => {
          expect(render(page, { enableGoogleTagManager: false })).not.toContain(
            "googletagmanager.com",
          );
        });
      });

      describe("when the flag is missing entirely", () => {
        /*
         * Every Response.render call site predates the flag and none of them
         * pass it. The partials have to treat "undefined" as off, or the guard
         * is decoration.
         */
        test("still leaves analytics out", () => {
          expect(render(page, {})).not.toContain("googletagmanager.com");
        });

        test("still renders the page body", () => {
          expect(render(page, {})).toContain(String(page.variables["message"]));
        });
      });

      describe("on the hosted product", () => {
        /*
         * Not even there. These pages are reached from product email and SMS -
         * an on-call engineer acknowledging a page, someone finishing an SSO
         * round trip - and nothing on them is OneUptime's to measure, least of
         * all with the advertising tags the Tag Manager container carries.
         */
        test("loads no Google tag", () => {
          const html: string = render(page, { enableGoogleTagManager: true });

          expect(html).not.toContain("googletagmanager.com");
          expect(html).not.toContain("window.dataLayer");
        });

        test("still loads no library from a CDN", () => {
          expect(
            externalHostsFetchedBy(
              render(page, { enableGoogleTagManager: true }),
            ),
          ).toEqual([]);
        });
      });
    });
  }

  describe("the font the on-call pages ask for", () => {
    const html: string = render(PAGES[0] as Page, {
      enableGoogleTagManager: false,
    });
    // Inter, split by script, one file a face (#12399).
    const interFonts: Array<string> = Array.from(
      new Set<string>(
        [
          ...html.matchAll(
            /url\('(\/oneuptime-assets\/fonts\/inter\/[^']+\.woff2)'\)/g,
          ),
        ].map((match: RegExpMatchArray): string => {
          return match[1]!;
        }),
      ),
    );

    test("is declared as local woff2 files, Inter split by script", () => {
      expect(interFonts.length).toBeGreaterThan(5);
      expect(html).not.toContain("InterVariable.woff2");
    });

    test("is files that exist", () => {
      for (const url of interFonts) {
        expect([
          url,
          fs.existsSync(
            path.join(
              VendorAssetsPath,
              ...url.slice("/oneuptime-assets/".length).split("/"),
            ),
          ),
        ]).toEqual([url, true]);
      }
    });

    test("draws Arabic script from Vazirmatn's one file, which is there (#12653)", () => {
      const arabicScriptFonts: Array<string> = Array.from(
        new Set<string>(
          [
            ...html.matchAll(
              /url\('(\/oneuptime-assets\/fonts\/vazirmatn\/[^']+\.woff2)'\)/g,
            ),
          ].map((match: RegExpMatchArray): string => {
            return match[1]!;
          }),
        ),
      );

      expect(arabicScriptFonts).toHaveLength(1);
      expect(
        fs.existsSync(
          path.join(
            VendorAssetsPath,
            ...arabicScriptFonts[0]!
              .slice("/oneuptime-assets/".length)
              .split("/"),
          ),
        ),
      ).toBe(true);
      expect(html).not.toContain("VazirmatnArabicVariable");
    });

    test("is preloaded, its latin letters, so the swap does not flash on a cold cache", () => {
      const preloaded: Array<string> = [
        ...html.matchAll(
          /<link rel="preload" href="([^"]+)" as="font" type="font\/woff2" crossorigin>/g,
        ),
      ].map((match: RegExpMatchArray): string => {
        return match[1]!;
      });

      expect(preloaded).toHaveLength(1);
      expect(preloaded[0]).toMatch(
        /^\/oneuptime-assets\/fonts\/inter\/inter-latin\.[0-9a-f]{10}\.woff2$/,
      );
      expect(interFonts).toContain(preloaded[0]);
    });

    test("no longer comes from Google Fonts", () => {
      expect(html).not.toContain("fonts.googleapis.com");
      expect(html).not.toContain("fonts.gstatic.com");
    });
  });
});
