import { afterEach, beforeEach, describe, expect, it } from "@jest/globals";
import fs from "fs";
import os from "os";
import path from "path";
import {
  createFrontendTailwindStylesheetLocator,
  findFrontendTailwindStylesheet,
  FrontendTailwindStylesheet,
  FrontendTailwindStylesheetLocator,
  TAILWIND_STYLESHEET_FILE_PATTERN,
  TAILWIND_STYLESHEET_RETRY_MS,
} from "../../FeatureSet/Frontend/FrontendTailwindStylesheet";
import { IMMUTABLE_DIST_CHUNK_PATTERN } from "../../FeatureSet/Frontend/FrontendStaticFiles";

/*
 * Each frontend links the Tailwind stylesheet its build wrote beside its
 * bundle (#12407): FrontendTailwindStylesheet.ts finds it, and
 * Frontend/Index.ts hands its address to the frontend's index.ejs as
 * tailwindStylesheetHref. Where none is found the page loads Tailwind's
 * runtime as it always did (Common/Server/Views/Partials/
 * TailwindStylesheet.ejs).
 */

interface EsbuildTailwindModule {
  STYLESHEET_FILE_PATTERN: RegExp;
  getStylesheetFileName: (css: string) => string;
}

// eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
const EsbuildTailwind: EsbuildTailwindModule = require(
  path.resolve(__dirname, "../../../Common/UI/esbuild-tailwind.js"),
) as EsbuildTailwindModule;

const FRONTEND_INDEX: string = path.resolve(
  __dirname,
  "../../FeatureSet/Frontend/Index.ts",
);

let distDirectory: string;

beforeEach(() => {
  distDirectory = fs.mkdtempSync(
    path.join(os.tmpdir(), "frontend-tailwind-stylesheet-"),
  );
});

afterEach(() => {
  fs.rmSync(distDirectory, { recursive: true, force: true });
});

const write: (name: string) => void = (name: string): void => {
  fs.writeFileSync(path.join(distDirectory, name), ".a{}");
};

describe("the stylesheet's name", () => {
  it("is the name the build writes, and the server's pattern is the build's", () => {
    const name: string = EsbuildTailwind.getStylesheetFileName(".ml-3{}");

    expect(name).toMatch(TAILWIND_STYLESHEET_FILE_PATTERN);
    expect(TAILWIND_STYLESHEET_FILE_PATTERN.source).toBe(
      EsbuildTailwind.STYLESHEET_FILE_PATTERN.source,
    );
  });

  it("is cached for a year, as every hashed chunk is, by the frontend server", () => {
    const immutable: RegExp = IMMUTABLE_DIST_CHUNK_PATTERN;

    for (const frontend of [
      "Accounts",
      "AdminDashboard",
      "Dashboard",
      "PublicDashboard",
      "StatusPage",
    ]) {
      expect(
        immutable.test(
          `/usr/src/app/FeatureSet/${frontend}/public/dist/${EsbuildTailwind.getStylesheetFileName(frontend)}`,
        ),
      ).toBe(true);
    }
  });
});

describe("findFrontendTailwindStylesheet", () => {
  it("finds the one the build wrote, at the frontend's address", () => {
    write("tailwind-0123456789AB.css");
    write("Index.js");
    write("chunk-ABCDEF12.js");

    expect(
      findFrontendTailwindStylesheet({
        distDirectory: distDirectory,
        hrefPrefix: "/dashboard/dist/",
      }),
    ).toEqual({
      fileName: "tailwind-0123456789AB.css",
      filePath: path.join(distDirectory, "tailwind-0123456789AB.css"),
      href: "/dashboard/dist/tailwind-0123456789AB.css",
    });
  });

  it("finds none where nothing was built, or the directory is missing", () => {
    write("Index.js");

    expect(
      findFrontendTailwindStylesheet({
        distDirectory: distDirectory,
        hrefPrefix: "/dashboard/dist/",
      }),
    ).toBeNull();
    expect(
      findFrontendTailwindStylesheet({
        distDirectory: path.join(distDirectory, "missing"),
        hrefPrefix: "/dashboard/dist/",
      }),
    ).toBeNull();
  });

  it("finds none of two - no build leaves two - so the page loads the runtime", () => {
    write("tailwind-0123456789AB.css");
    write("tailwind-BA9876543210.css");

    expect(
      findFrontendTailwindStylesheet({
        distDirectory: distDirectory,
        hrefPrefix: "/dashboard/dist/",
      }),
    ).toBeNull();
  });

  it.each([
    "tailwind-0123456789ab.css",
    "tailwind-0123456789A.css",
    "tailwind-0123456789ABC.css",
    "tailwind-3.4.5.js",
    "tailwind.css",
    "tailwind-0123456789AB.css.map",
    "Index.css",
  ])("is never %s, which no build writes", (name: string) => {
    write(name);

    expect(
      findFrontendTailwindStylesheet({
        distDirectory: distDirectory,
        hrefPrefix: "/dashboard/dist/",
      }),
    ).toBeNull();
  });
});

describe("createFrontendTailwindStylesheetLocator", () => {
  const locatorAt: (clock: {
    now: number;
  }) => FrontendTailwindStylesheetLocator = (clock: {
    now: number;
  }): FrontendTailwindStylesheetLocator => {
    return createFrontendTailwindStylesheetLocator({
      distDirectory: distDirectory,
      hrefPrefix: "/accounts/dist/",
      now: (): number => {
        return clock.now;
      },
    });
  };

  it("keeps the one it found while its file is there", () => {
    const clock: { now: number } = { now: 0 };
    const locate: FrontendTailwindStylesheetLocator = locatorAt(clock);

    write("tailwind-0123456789AB.css");

    expect(locate()?.href).toBe("/accounts/dist/tailwind-0123456789AB.css");

    // A second file - which it would refuse - is not looked for while the first is there.
    write("tailwind-BA9876543210.css");
    clock.now += TAILWIND_STYLESHEET_RETRY_MS * 10;

    expect(locate()?.href).toBe("/accounts/dist/tailwind-0123456789AB.css");
  });

  it("finds the next one at once when a rebuild replaces it", () => {
    const clock: { now: number } = { now: 0 };
    const locate: FrontendTailwindStylesheetLocator = locatorAt(clock);

    write("tailwind-0123456789AB.css");
    expect(locate()?.fileName).toBe("tailwind-0123456789AB.css");

    // npm run dev's watch: a new file, the old one taken away.
    write("tailwind-BA9876543210.css");
    fs.rmSync(path.join(distDirectory, "tailwind-0123456789AB.css"));

    expect(locate()?.fileName).toBe("tailwind-BA9876543210.css");
  });

  it("looks again for one that was not there, at most every few seconds", () => {
    const clock: { now: number } = { now: 1000 };
    const locate: FrontendTailwindStylesheetLocator = locatorAt(clock);

    expect(locate()).toBeNull();

    write("tailwind-0123456789AB.css");
    clock.now += TAILWIND_STYLESHEET_RETRY_MS - 1;

    // Not yet: a frontend with none is not read on every page.
    expect(locate()).toBeNull();

    clock.now += 1;

    const found: FrontendTailwindStylesheet | null = locate();

    expect(found?.href).toBe("/accounts/dist/tailwind-0123456789AB.css");
  });

  it("finds none once its file is gone and nothing took its place", () => {
    const clock: { now: number } = { now: 0 };
    const locate: FrontendTailwindStylesheetLocator = locatorAt(clock);

    write("tailwind-0123456789AB.css");
    expect(locate()).not.toBeNull();

    fs.rmSync(path.join(distDirectory, "tailwind-0123456789AB.css"));

    expect(locate()).toBeNull();
  });
});

/*
 * Index.ts starts a server when imported, so how it hands the address to
 * each page is read from its source (as ContentSecurityPolicyWiring.test.ts
 * reads it).
 */
describe("the frontend server", () => {
  const code: string = fs
    .readFileSync(FRONTEND_INDEX, "utf8")
    .replace(/\/\*[\s\S]*?\*\//g, " ")
    .replace(/\/\/.*$/gm, " ")
    .replace(/\s+/g, " ");

  it("hands every frontend's page its stylesheet, before the frontend's own variables", () => {
    const defaults: number = code.indexOf(
      "tailwindStylesheetHref: getTailwindStylesheetHref(frontendConfig)",
    );
    const own: number = code.indexOf(
      "await frontendConfig.getVariablesToRenderIndexPage(req, res)",
    );

    expect(defaults).toBeGreaterThan(-1);
    expect(own).toBeGreaterThan(defaults);
    expect(code).toContain(
      "variables = { ...variables, ...variablesToRenderIndexPage, }",
    );
  });

  it("looks for each frontend's stylesheet in its own dist directory, at its own address", () => {
    expect(code).toContain("distDirectory: `${frontend.publicPath}/dist`");
    expect(code).toContain("hrefPrefix: `${frontend.routePrefix}/dist/`");
  });

  it("hands a form's own domain the sign-in app's stylesheet, at the address the sign-in app is served from", () => {
    expect(code).toContain(
      "tailwindStylesheetHref: getTailwindStylesheetHref({ routePrefix: AccountsRoutePrefix, publicPath: AccountsPublicPath, })",
    );
    expect(code).toContain('const AccountsRoutePrefix: string = "/accounts";');
    expect(code).toContain(
      'registerFrontendApp({ routePrefix: "/accounts", publicPath: AccountsPublicPath,',
    );
  });

  it("has a status page load the runtime where its own code is served, in every answer", () => {
    expect(code).toContain(
      '(await statusPageLoadsTailwindRuntime({ req: req, statusPageData: statusPageData, isPreviewPage: isPreviewPage, getStylesheetClasses: (): ReadonlySet<string> | null => { return getTailwindStylesheetClasses({ routePrefix: "/status-page", publicPath: StatusPagePublicPath, }); }, })) ? { tailwindStylesheetHref: null } : {}',
    );
    // Unless the status page app's own stylesheet holds every class the page's HTML writes (#12502).
    expect(code).toContain(
      "return stylesheet ? getFrontendTailwindStylesheetClasses(stylesheet) : null;",
    );
    expect(code).toContain(
      'const StatusPageFrontendConfig: FrontendConfig = { routePrefix: "/status-page", publicPath: StatusPagePublicPath,',
    );
    // The page's answer, and the one for no page.
    expect(code.split("...tailwindRuntimeVariables,").length - 1).toBe(2);
  });
});
