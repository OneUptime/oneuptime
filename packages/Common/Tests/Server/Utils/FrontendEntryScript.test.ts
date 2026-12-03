import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import fs from "fs";
import os from "os";
import path from "path";
import {
  BUILD_MANIFEST_FILE_NAME,
  createFrontendEntryScriptLocator,
  ENTRY_SCRIPT_FILE_PATTERN,
  FrontendEntryScriptLocator,
  readFrontendEntryScriptFileName,
  UNHASHED_ENTRY_SCRIPT_FILE_NAME,
} from "../../../Server/Utils/FrontendEntryScript";

/*
 * Each frontend's page loads the entry script its build named (#12411): a
 * production build names it for its content, Index-<HASH>.js, and says so
 * in build.json (Common/UI/esbuild-config.js, whose real build
 * Tests/UI/EsbuildBuildIdentity.test.ts reads back through this);
 * FrontendEntryScript.ts reads it from there, and the server that renders
 * the page hands its address to the frontend's index.ejs as entryScriptSrc.
 * A browser keeps such a file for a year, where Index.js - the same name in
 * every build - was sent again in full on every load. Where build.json names
 * none, the page loads Index.js as it always did.
 */

const APP_FRONTEND_INDEX: string = path.resolve(
  __dirname,
  "../../../../App/FeatureSet/Frontend/Index.ts",
);

const START_SERVER: string = path.resolve(
  __dirname,
  "../../../Server/Utils/StartServer.ts",
);

let distDirectory: string;

beforeEach(() => {
  distDirectory = fs.mkdtempSync(
    path.join(os.tmpdir(), "frontend-entry-script-"),
  );
});

afterEach(() => {
  fs.rmSync(distDirectory, { recursive: true, force: true });
});

const manifestPath: () => string = (): string => {
  return path.join(distDirectory, BUILD_MANIFEST_FILE_NAME);
};

const writeManifest: (manifest: unknown) => void = (
  manifest: unknown,
): void => {
  fs.writeFileSync(
    manifestPath(),
    typeof manifest === "string" ? manifest : JSON.stringify(manifest),
  );
};

// A build.json as a production build writes it, naming `entry`.
const built: (entry: unknown) => Record<string, unknown> = (
  entry: unknown,
): Record<string, unknown> => {
  return {
    buildId: "18.3.0-0123456789ab-0123456789ab",
    version: "18.3.0",
    gitSha: "0123456789abcdef",
    entry: entry,
  };
};

// One that names no entry: watch()'s, or a build's from before #12411.
const NAMES_NO_ENTRY: Record<string, string> = {
  buildId: "dev-local-0123456789ab",
  version: "",
  gitSha: "",
};

// build.json written again, later than `before`.
const writtenLater: (before: fs.Stats) => void = (before: fs.Stats): void => {
  fs.utimesSync(
    manifestPath(),
    before.atime,
    new Date(before.mtime.getTime() + 2000),
  );
};

/*
 * build.json's time, set to a whole second: a time read back from a file
 * keeps fractions of a millisecond that a Date would lose.
 */
const writtenAt: (seconds: number) => void = (seconds: number): void => {
  fs.utimesSync(manifestPath(), seconds, seconds);
};

describe("the entry's name", () => {
  test("is Index.js, or Index-<HASH>.js in esbuild's hash alphabet", () => {
    for (const name of [
      "Index.js",
      "Index-VBWK6RSS.js",
      "Index-ABCDEFGH.js",
      "Index-A2B3C4D5E6.js",
    ]) {
      expect(name).toMatch(ENTRY_SCRIPT_FILE_PATTERN);
    }

    for (const name of [
      "Index-vbwk6rss.js",
      "Index-ABCDEFG.js",
      "Index-ABCDEFGH.css",
      "Index-ABCDEFGH.js.map",
      "Index-ABCDEFGH.js.br",
      "chunk-ABCDEFGH.js",
      "../Index-ABCDEFGH.js",
      "dist/Index-ABCDEFGH.js",
      "https://example.com/Index-ABCDEFGH.js",
      "Index-ABCDEFGH.js?x=1",
      "Index.mjs",
      "",
    ]) {
      expect(name).not.toMatch(ENTRY_SCRIPT_FILE_PATTERN);
    }

    expect(UNHASHED_ENTRY_SCRIPT_FILE_NAME).toBe("Index.js");
    expect(BUILD_MANIFEST_FILE_NAME).toBe("build.json");
  });
});

describe("readFrontendEntryScriptFileName", () => {
  test("is the entry a production build's build.json names", () => {
    writeManifest(built("Index-VBWK6RSS.js"));

    expect(readFrontendEntryScriptFileName(manifestPath())).toBe(
      "Index-VBWK6RSS.js",
    );
  });

  test("is Index.js where build.json names none, or names Index.js", () => {
    writeManifest(NAMES_NO_ENTRY);

    expect(readFrontendEntryScriptFileName(manifestPath())).toBe("Index.js");

    writeManifest(built("Index.js"));

    expect(readFrontendEntryScriptFileName(manifestPath())).toBe("Index.js");
  });

  test("is Index.js where there is no build.json, or none a build finished writing", () => {
    expect(readFrontendEntryScriptFileName(manifestPath())).toBe("Index.js");

    for (const written of ['{"buildId": "18.3.0', "", "null", "[]", '"x"']) {
      writeManifest(written);

      expect([
        written,
        readFrontendEntryScriptFileName(manifestPath()),
      ]).toEqual([written, "Index.js"]);
    }
  });

  test.each([
    "../../../Server/Index.js",
    "/etc/passwd",
    "https://example.com/Index-VBWK6RSS.js",
    "//example.com/Index-VBWK6RSS.js",
    'Index-VBWK6RSS.js"><script>alert(1)</script>',
    "Index-VBWK6RSS.js?v=1",
    "chunk-VBWK6RSS.js",
    "Index-vbwk6rss.js",
  ])("never names %s, which is no entry a build writes", (entry: string) => {
    writeManifest(built(entry));

    expect(readFrontendEntryScriptFileName(manifestPath())).toBe("Index.js");
  });

  test("never names an entry that is not a string", () => {
    for (const entry of [42, true, null, ["Index-VBWK6RSS.js"], { a: 1 }]) {
      writeManifest(built(entry));

      expect(readFrontendEntryScriptFileName(manifestPath())).toBe("Index.js");
    }
  });
});

describe("createFrontendEntryScriptLocator", () => {
  const locator: () => FrontendEntryScriptLocator =
    (): FrontendEntryScriptLocator => {
      return createFrontendEntryScriptLocator({
        distDirectory: distDirectory,
        srcPrefix: "/dashboard/dist/",
      });
    };

  test("is the address of the entry build.json names, under the frontend's /dist/", () => {
    writeManifest(built("Index-VBWK6RSS.js"));

    expect(locator()()).toBe("/dashboard/dist/Index-VBWK6RSS.js");
  });

  test("is Index.js's address where nothing was built", () => {
    const locate: FrontendEntryScriptLocator = locator();

    expect(locate()).toBe("/dashboard/dist/Index.js");
    expect(locate()).toBe("/dashboard/dist/Index.js");
  });

  test("reads build.json once, and again only when a build has written it since", () => {
    const locate: FrontendEntryScriptLocator = locator();

    writeManifest(built("Index-VBWK6RSS.js"));
    writtenAt(1_700_000_000);

    expect(locate()).toBe("/dashboard/dist/Index-VBWK6RSS.js");

    // The same size, at the same time: not read again, so not seen.
    writeManifest(built("Index-ABCDEFGH.js"));
    writtenAt(1_700_000_000);

    expect(locate()).toBe("/dashboard/dist/Index-VBWK6RSS.js");

    writtenAt(1_700_000_002);

    expect(locate()).toBe("/dashboard/dist/Index-ABCDEFGH.js");
  });

  test("follows a production build while the server runs: Index.js while it empties the folder, its entry once build.json is written", () => {
    const locate: FrontendEntryScriptLocator = locator();

    writeManifest(built("Index-VBWK6RSS.js"));
    expect(locate()).toBe("/dashboard/dist/Index-VBWK6RSS.js");

    // build() empties the folder first, and writes build.json last.
    fs.rmSync(manifestPath());
    expect(locate()).toBe("/dashboard/dist/Index.js");

    writeManifest(built("Index-ABCDEFGH.js"));
    expect(locate()).toBe("/dashboard/dist/Index-ABCDEFGH.js");
  });

  test("follows a development build that starts over a production one: watch() writes a build.json that names no entry", () => {
    const locate: FrontendEntryScriptLocator = locator();

    writeManifest(built("Index-VBWK6RSS.js"));
    const production: fs.Stats = fs.statSync(manifestPath());

    expect(locate()).toBe("/dashboard/dist/Index-VBWK6RSS.js");

    writeManifest(NAMES_NO_ENTRY);
    writtenLater(production);

    expect(locate()).toBe("/dashboard/dist/Index.js");
  });

  test("each frontend's at its own address", () => {
    writeManifest(built("Index-VBWK6RSS.js"));

    expect(
      createFrontendEntryScriptLocator({
        distDirectory: distDirectory,
        srcPrefix: "/status-page/dist/",
      })(),
    ).toBe("/status-page/dist/Index-VBWK6RSS.js");
  });
});

/*
 * The servers start when imported, so how they hand the address to each
 * page is read from their source (as App/Tests/FeatureSet/
 * FrontendTailwindStylesheet.test.ts reads it), less the comments that
 * start a line of their own: StartServer.ts's code spells "/*" in a route
 * (`/${appName}/dist/*`), which is no comment.
 */
const codeOf: (file: string) => string = (file: string): string => {
  return fs
    .readFileSync(file, "utf8")
    .replace(/^[ \t]*\/\*[\s\S]*?\*\//gm, " ")
    .replace(/^[ \t]*\/\/.*$/gm, " ")
    .replace(/\s+/g, " ");
};

describe("the App", () => {
  const code: string = codeOf(APP_FRONTEND_INDEX);

  test("hands every frontend's page its entry", () => {
    expect(code).toContain("entryScriptSrc: getEntryScriptSrc(frontendConfig)");
  });

  test("looks for each frontend's entry in its own dist directory, at its own address", () => {
    expect(code).toContain(
      "createFrontendEntryScriptLocator({ distDirectory: `${frontend.publicPath}/dist`, srcPrefix: `${frontend.routePrefix}/dist/`, })",
    );
  });

  test("hands a form's own domain the sign-in app's entry, at the address the sign-in app is served from", () => {
    expect(code).toContain(
      "entryScriptSrc: getEntryScriptSrc({ routePrefix: AccountsRoutePrefix, publicPath: AccountsPublicPath, })",
    );
  });
});

describe("a frontend's standalone server", () => {
  const code: string = codeOf(START_SERVER);

  test("hands its page its entry, from its own build, at its own address", () => {
    expect(code).toContain(
      'createFrontendEntryScriptLocator({ distDirectory: path.resolve(process.cwd(), "public", "dist"), srcPrefix: `/${appName}/dist/`, })',
    );
    expect(code).toContain(
      "enableGoogleTagManager: GoogleTagManagerEnabled, entryScriptSrc: getEntryScriptSrc(), ...variables,",
    );
  });
});
