import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { APP_DIR, REPO_ROOT, readSource } from "./RouteReservationSource";

/*
 * Every file a frontend's page names under its own /<prefix>/assets/ is one
 * the frontend has (#12404).
 *
 * The sign-in page linked its app manifest as
 * /accounts/assets/img/favicons/ma, a name cut short, and Chromium fetches
 * a page's manifest on every load: each view of the most-loaded page of the
 * product cost a request that walked the App's routes to a 404 that no one
 * may keep, and a console error. The status page's favicon, when the server
 * could not name the page's own, was /status-page/assets/images/favicon.png,
 * in a folder that has never existed (it is img/). Nothing checked that what
 * a page names is there.
 *
 * Read from each frontend's index.ejs as written, so every branch of the
 * template is checked, not only the one a render takes. A file is there when
 * it is in the frontend's public/ folder, or when it is one of those the
 * frontends' build copies into it (Common/UI/esbuild-config.js,
 * copyTailwindAsset), which are not committed.
 */

/* eslint-disable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */
const EsbuildConfig: {
  TAILWIND_FILENAME: string;
  TAILWIND_READING_DIRECTION_FILENAME: string;
} = require(path.join(REPO_ROOT, "Common", "UI", "esbuild-config.js"));
/* eslint-enable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */

interface Frontend {
  folder: string;
  prefix: string;
}

const FRONTENDS: Array<Frontend> = [
  { folder: "Accounts", prefix: "accounts" },
  { folder: "Dashboard", prefix: "dashboard" },
  { folder: "AdminDashboard", prefix: "admin" },
  { folder: "StatusPage", prefix: "status-page" },
  { folder: "PublicDashboard", prefix: "public-dashboard" },
];

// What the build copies into every frontend's assets/js/.
const BUILT_ASSETS: Array<string> = [
  `assets/js/${EsbuildConfig.TAILWIND_FILENAME}`,
  `assets/js/${EsbuildConfig.TAILWIND_READING_DIRECTION_FILENAME}`,
];

/*
 * The files under /<prefix>/assets/ that `template` names, without their
 * query or fragment. A folder (runtimeDirectory: '/accounts/assets/js/') is
 * not a file, and an address the template finishes with an expression
 * (.../apple-splash-<%= size %>.png) cannot be read from the source.
 */
function assetsNamedIn(template: string, prefix: string): Array<string> {
  const pattern: RegExp = new RegExp(
    `/${prefix}/(assets/[^"'\\s)<>?#]*)(.?)`,
    "g",
  );
  const named: Set<string> = new Set();

  for (const match of template.matchAll(pattern)) {
    const asset: string = match[1] || "";
    const next: string = match[2] || "";

    if (asset.endsWith("/") || next === "<") {
      continue;
    }

    named.add(asset);
  }

  return Array.from(named).sort();
}

function isThere(frontend: Frontend, asset: string): boolean {
  return (
    BUILT_ASSETS.includes(asset) ||
    fs.existsSync(
      path.join(APP_DIR, "FeatureSet", frontend.folder, "public", asset),
    )
  );
}

function templateOf(frontend: Frontend): string {
  return readSource(
    APP_DIR,
    "FeatureSet",
    frontend.folder,
    "views",
    "index.ejs",
  );
}

describe("a frontend's page names only files it has", () => {
  test.each(FRONTENDS)(
    "$folder: every file under /$prefix/assets/ its index.ejs names",
    (frontend: Frontend) => {
      const named: Array<string> = assetsNamedIn(
        templateOf(frontend),
        frontend.prefix,
      );

      /*
       * The page names its Tailwind runtime at least. Its fonts are the
       * product's, named under /oneuptime-assets: Inter since #12399, the
       * Arabic script's since #12653.
       */
      expect(named).toEqual(expect.arrayContaining(BUILT_ASSETS));

      expect(
        named.filter((asset: string): boolean => {
          return !isThere(frontend, asset);
        }),
      ).toEqual([]);
    },
  );

  test("the sign-in page's favicons and the status page's fallback favicon are among the files checked", () => {
    const accounts: Array<string> = assetsNamedIn(
      templateOf(FRONTENDS[0]!),
      "accounts",
    );
    const statusPage: Array<string> = assetsNamedIn(
      templateOf(FRONTENDS[3]!),
      "status-page",
    );

    expect(accounts).toContain("assets/img/favicons/favicon.ico");
    expect(statusPage).toContain("assets/img/favicons/favicon-32x32.png");
  });
});

describe("what is read as a file a page names", () => {
  test("an address in an attribute, a script or a style, without its query or fragment", () => {
    expect(
      assetsNamedIn(
        [
          '<link rel="manifest" href="/accounts/assets/img/favicons/ma">',
          "<script src='/accounts/assets/js/landing.base.js?v=2'></script>",
          "src: url('/accounts/assets/fonts/Inter.woff2#iefix') format('woff2')",
          '<link href="/dashboard/assets/img/logo.svg">',
        ].join("\n"),
        "accounts",
      ),
    ).toEqual([
      "assets/fonts/Inter.woff2",
      "assets/img/favicons/ma",
      "assets/js/landing.base.js",
    ]);
  });

  test("not a folder, nor an address an expression finishes", () => {
    expect(
      assetsNamedIn(
        [
          "runtimeDirectory: '/accounts/assets/js/'",
          '<link href="/accounts/assets/img/splash/apple-splash-<%= size %>.png">',
        ].join("\n"),
        "accounts",
      ),
    ).toEqual([]);
  });

  test("a file the frontend does not have is not there; one the build copies in is", () => {
    const accounts: Frontend = FRONTENDS[0]!;

    expect(isThere(accounts, "assets/img/favicons/ma")).toBe(false);
    expect(isThere(accounts, "assets/img/favicons/site.webmanifest")).toBe(
      true,
    );
    expect(isThere(accounts, BUILT_ASSETS[0]!)).toBe(true);
  });
});
