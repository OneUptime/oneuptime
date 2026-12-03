import APIReferenceFeatureSet from "../../FeatureSet/APIReference/Index";
import DocsFeatureSet from "../../FeatureSet/Docs/Index";
import {
  DOCS_STATIC_IMMUTABLE_CACHE_CONTROL,
  DOCS_STATIC_PICTURE_CACHE_CONTROL,
} from "../../FeatureSet/Docs/Utils/DocsStaticAssets";
import Express, { ExpressApplication } from "Common/Server/Utils/Express";
import { afterAll, beforeAll, describe, expect, it, jest } from "@jest/globals";
import crypto from "crypto";
import fs from "fs";
import { AddressInfo } from "net";
import { createServer, Server } from "http";
import path from "path";

/*
 * THE DOCS' OWN FILES ARE KEPT BY THE BROWSER (#12398), through the docs'
 * and the API reference's real routes and views.
 *
 * Every docs page loads the stylesheet, two fonts and two logos from
 * /docs/static, which were sent with serve-static's `public, max-age=0`:
 * a browser asked the App about each of them again on every page it
 * opened. The pages now link each by its content (?v=, the first twelve
 * hex digits of its SHA-256), and a request that names a file's current
 * content is kept a year. Anything else is answered as it was - the
 * installers among them - but a picture, a day.
 *
 * The API reference's files were meant to be kept 30 days: serve-static
 * read its 2592000 as milliseconds, 43 minutes.
 */

jest.mock("../../FeatureSet/Docs/Utils/Config", () => {
  const nodePath: typeof path = jest.requireActual("path") as typeof path;
  const root: string = nodePath.resolve(__dirname, "../../FeatureSet/Docs");

  return {
    ContentPath: nodePath.join(root, "Content"),
    StaticPath: nodePath.join(root, "Static"),
    ViewsPath: nodePath.join(root, "Views"),
  };
});

jest.mock("../../FeatureSet/APIReference/Utils/Config", () => {
  const nodePath: typeof path = jest.requireActual("path") as typeof path;
  const root: string = nodePath.resolve(
    __dirname,
    "../../FeatureSet/APIReference",
  );

  return {
    ViewsPath: nodePath.join(root, "views"),
    StaticPath: nodePath.join(root, "Static"),
    CodeExamplesPath: nodePath.join(root, "CodeExamples"),
  };
});

const DOCS_STATIC: string = path.resolve(
  __dirname,
  "../../FeatureSet/Docs/Static",
);

const PAGE: string = "/docs/en/introduction/getting-started";

/*
 * The files every docs page loads, as they sit under Static/: its scripts
 * among them, since they left the page (#12600). Inter is not one of them:
 * every page of the product draws it from the same files, Common's
 * /oneuptime-assets/fonts/inter (#12399).
 */
const PAGE_FILES: Array<string> = [
  "/css/style.css",
  "/js/code-highlight.js",
  "/js/diagrams.js",
  "/js/docs.js",
  "/fonts/JetBrainsMono-Regular.woff2",
  "/fonts/JetBrainsMono-Medium.woff2",
  "/images/logo-light.svg",
  "/images/logo-dark.svg",
];

const SERVE_STATIC_DEFAULT: string = "public, max-age=0";

let server: Server;
let origin: string;

beforeAll(async () => {
  const app: ExpressApplication = Express.getExpressApp();
  app.set("view engine", "ejs");
  await DocsFeatureSet.init();
  await APIReferenceFeatureSet.init();
  server = createServer(app);
  await new Promise<void>((resolve: () => void) => {
    server.listen(0, "127.0.0.1", resolve);
  });
  origin = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
});

afterAll(async () => {
  if (!server) {
    return;
  }

  // fetch keeps its connections open for reuse; close them with the server.
  server.closeAllConnections();
  await new Promise<void>(
    (resolve: () => void, reject: (error: Error) => void) => {
      server.close((error?: Error) => {
        return error ? reject(error) : resolve();
      });
    },
  );
});

// The version a file's address names: its content's, as the server computes it.
const versionOf: (file: string) => string = (file: string): string => {
  return crypto
    .createHash("sha256")
    .update(fs.readFileSync(path.join(DOCS_STATIC, file)))
    .digest("hex")
    .slice(0, 12);
};

// Every address under /docs/static a page names, in the order it names them.
const staticAddresses: (html: string) => Array<string> = (
  html: string,
): Array<string> => {
  return Array.from(
    html.matchAll(/\/docs\/static\/[^"'()\s<>]+/g),
    (match: RegExpMatchArray): string => {
      return match[0].replace(/&amp;/g, "&");
    },
  );
};

interface Answer {
  status: number;
  cacheControl: string | null;
  contentType: string | null;
}

const ask: (address: string) => Promise<Answer> = async (
  address: string,
): Promise<Answer> => {
  const response: globalThis.Response = await fetch(`${origin}${address}`);

  await response.arrayBuffer();

  return {
    status: response.status,
    cacheControl: response.headers.get("cache-control"),
    contentType: response.headers.get("content-type"),
  };
};

const readPage: (address: string) => Promise<string> = async (
  address: string,
): Promise<string> => {
  const response: globalThis.Response = await fetch(`${origin}${address}`);

  return response.text();
};

describe("a docs page", () => {
  it("links its stylesheet, scripts, fonts and logos by their content", async () => {
    const addresses: Array<string> = staticAddresses(await readPage(PAGE));

    for (const file of PAGE_FILES) {
      expect(addresses).toContain(`/docs/static${file}?v=${versionOf(file)}`);
    }

    // Nothing of these is linked by its plain address any more.
    const linkedByContent: RegExp =
      /^\/docs\/static\/(css|fonts|js|images\/logo)/;

    for (const address of addresses) {
      if (linkedByContent.test(address)) {
        expect(address).toMatch(/\?v=[0-9a-f]{12}$/);
      }
    }
  });

  it("preloads each font at the address its @font-face loads, so the preload is used", async () => {
    const html: string = await readPage(PAGE);

    const preloaded: Array<string> = Array.from(
      html.matchAll(/<link rel="preload" href="([^"]+)" as="font"/g),
      (match: RegExpMatchArray): string => {
        return match[1] as string;
      },
    );

    expect(preloaded).toHaveLength(2);
    // Inter's latin letters, named for their content, where every page names them.
    expect(preloaded[0]).toMatch(
      /^\/oneuptime-assets\/fonts\/inter\/inter-latin\.[0-9a-f]{10}\.woff2$/,
    );
    expect(preloaded[1]).toBe(
      `/docs/static/fonts/JetBrainsMono-Regular.woff2?v=${versionOf("/fonts/JetBrainsMono-Regular.woff2")}`,
    );
    expect(html).not.toContain("InterVariable");

    for (const address of preloaded) {
      expect(html).toContain(`url('${address}')`);
    }
  });

  it("each of them is kept a year, never asked about again", async () => {
    for (const file of PAGE_FILES) {
      const answer: Answer = await ask(
        `/docs/static${file}?v=${versionOf(file)}`,
      );

      expect({ file, ...answer }).toMatchObject({
        file,
        status: 200,
        cacheControl: DOCS_STATIC_IMMUTABLE_CACHE_CONTROL,
      });
    }
  });

  it("the page the docs answer for an address they do not have links them the same way", async () => {
    const response: globalThis.Response = await fetch(
      `${origin}/docs/en/introduction/no-such-page`,
    );
    const html: string = await response.text();

    expect(response.status).toBe(404);
    expect(staticAddresses(html)).toContain(
      `/docs/static/css/style.css?v=${versionOf("/css/style.css")}`,
    );
  });
});

describe("a file asked for by another address", () => {
  it("at its plain address, as a page from before links it, is answered as it was", async () => {
    expect(await ask("/docs/static/css/style.css")).toMatchObject({
      status: 200,
      cacheControl: SERVE_STATIC_DEFAULT,
    });
  });

  it("with a version that is not its content, as another build's page links it, is never kept a year", async () => {
    for (const version of ["000000000000", "not-a-version", ""]) {
      expect(
        await ask(`/docs/static/css/style.css?v=${version}`),
      ).toMatchObject({ status: 200, cacheControl: SERVE_STATIC_DEFAULT });
    }

    // The right version, said twice, is not one version.
    const right: string = versionOf("/css/style.css");

    expect(
      await ask(`/docs/static/css/style.css?v=${right}&v=${right}`),
    ).toMatchObject({ status: 200, cacheControl: SERVE_STATIC_DEFAULT });
  });

  it("a picture at its plain address - a screenshot, a page's image - is kept a day", async () => {
    const screenshot: string | undefined = fs
      .readdirSync(path.join(DOCS_STATIC, "images", "screens", "en"))
      .find((name: string): boolean => {
        return name.endsWith(".webp");
      });

    expect(screenshot).toBeDefined();

    for (const address of [
      `/docs/static/images/screens/en/${screenshot}`,
      "/docs/static/images/CreateService.png",
      "/docs/static/images/logo-light.svg",
    ]) {
      expect({ address, ...(await ask(address)) }).toMatchObject({
        address,
        status: 200,
        cacheControl: DOCS_STATIC_PICTURE_CACHE_CONTROL,
      });
    }
  });
});

describe("the installers", () => {
  it.each([
    "/scripts/infrastructure-agent/install.sh",
    "/scripts/host-collector/install.sh",
    "/scripts/host-collector/install.ps1",
  ])(
    "%s is still sent as text, with its short life - even with its content's version",
    async (file: string) => {
      for (const address of [
        `/docs/static${file}`,
        `/docs/static${file}?v=${versionOf(file)}`,
      ]) {
        expect({ address, ...(await ask(address)) }).toMatchObject({
          address,
          status: 200,
          contentType: "text/plain; charset=utf-8",
          cacheControl: SERVE_STATIC_DEFAULT,
        });
      }
    },
  );
});

describe("the API reference's files", () => {
  it.each([
    "/reference/fonts/JetBrainsMono-Regular.woff2",
    "/reference/fonts/JetBrainsMono-Medium.woff2",
    "/reference/favicon.ico",
  ])("%s is kept 30 days, as it was meant to be", async (address: string) => {
    expect(await ask(address)).toMatchObject({
      status: 200,
      cacheControl: "public, max-age=2592000",
    });
  });
});
