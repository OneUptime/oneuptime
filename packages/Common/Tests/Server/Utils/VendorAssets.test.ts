import {
  afterAll,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import childProcess from "child_process";
import fs from "fs";
import path from "path";
import http, { IncomingMessage, Server, createServer } from "http";
import { AddressInfo } from "net";
import {
  ExpressResponse,
  createExpressApp,
} from "../../../Server/Utils/Express";
import mountVendorAssets, {
  ARABIC_SCRIPT_FONT_FILE_PATTERN,
  BrandAssetsPath,
  IMMUTABLE_CACHE_CONTROL,
  INTER_SUBSET_FILE_PATTERN,
  MermaidBuildPath,
  MermaidEntryFilename,
  MermaidEntryUrl,
  MountVendorAssetsFunction,
  OneUptimeDarkLogoUrl,
  OneUptimeFaviconUrl,
  OneUptimeLogoUrl,
  VendorAssetsPath,
  VendorAssetsRoute,
  setVendorAssetHeaders,
} from "../../../Server/Utils/VendorAssets";
import {
  MERMAID_BROWSER_BUILD_DIRECTORY,
  MERMAID_BROWSER_ENTRY,
} from "../../../UI/esbuild-mermaid";

type GenericSendBody = (body: string) => void;

/*
 * These run against a real Express app on a real socket rather than against a
 * mocked app.use(). The bug this whole change exists to fix is a URL that
 * resolves to nothing at runtime - a test that only checks which middleware
 * got registered would pass with the files missing, the route mistyped, or a
 * catch-all mounted ahead of it, which is every way this can actually break.
 *
 * Requests go through node:http rather than fetch because Common's Jest
 * environment is jsdom, which supplies no fetch.
 */

interface AssetResponse {
  status: number;
  contentType: string;
  cacheControl: string;
  etag: string;
  body: Buffer;
  text: string;
}

/*
 * The relative imports of a minified ES module: `from"./x.mjs"`,
 * `import"./x.mjs"` and the dynamic `import("./x.mjs")` mermaid loads every
 * diagram type through.
 */
const RELATIVE_IMPORT: RegExp =
  /(?:from|import)\s*\(?\s*["'](\.{1,2}\/[^"']+)["']/g;

function relativeImportsOf(source: string): Array<string> {
  const specifiers: Array<string> = [];

  for (const match of source.matchAll(RELATIVE_IMPORT)) {
    if (match[1]) {
      specifiers.push(match[1]);
    }
  }

  return specifiers;
}

// KaTeX's own error prefix: present in every copy of katex, minified or not.
const KATEX_MARKER: string = "KaTeX parse error";

const INSTALLED_KATEX_VERSION: string = (
  JSON.parse(
    fs.readFileSync(require.resolve("katex/package.json"), "utf8"),
  ) as { version: string }
).version;

const INDEX_PAGE: string = "<html>index</html>";

const REPOSITORY_ROOT: string = path.resolve(
  __dirname,
  "..",
  "..",
  "..",
  "..",
  "..",
);

/*
 * The mermaid build the App and Home images make (their Dockerfiles run
 * Common/Scripts/build-mermaid-browser.js), made here the same way, into the
 * directory the mount serves. No other test writes that directory.
 */
const buildMermaidForTheMount: () => void = (): void => {
  childProcess.execFileSync(
    process.execPath,
    [
      path.resolve(
        __dirname,
        "..",
        "..",
        "..",
        "Scripts",
        "build-mermaid-browser.js",
      ),
    ],
    { encoding: "utf8", stdio: "pipe" },
  );
};

describe("vendored browser assets", () => {
  let server: Server;
  let port: number;

  beforeAll(async () => {
    buildMermaidForTheMount();

    const app: ReturnType<typeof createExpressApp> = createExpressApp();

    mountVendorAssets(app);

    /*
     * The catch-all every frontend service registers, so the tests below prove
     * the asset mount answers first rather than falling through to an index
     * page - a 200 full of HTML is the failure mode that looks like success.
     */
    app.get("/*", (_request: unknown, response: { send: GenericSendBody }) => {
      return response.send(INDEX_PAGE);
    });

    server = createServer(app);

    await new Promise<void>((resolve: () => void) => {
      server.listen(0, "127.0.0.1", resolve);
    });

    port = (server.address() as AddressInfo).port;
  });

  afterAll(async () => {
    await new Promise<void>((resolve: () => void) => {
      server.close(() => {
        resolve();
      });
    });
  });

  type GetAsset = (
    urlPath: string,
    headers?: Record<string, string>,
  ) => Promise<AssetResponse>;

  const getAsset: GetAsset = (
    urlPath: string,
    headers?: Record<string, string>,
  ): Promise<AssetResponse> => {
    return new Promise<AssetResponse>(
      (
        resolve: (value: AssetResponse) => void,
        reject: (reason: Error) => void,
      ) => {
        const request: http.ClientRequest = http.get(
          { host: "127.0.0.1", port, path: urlPath, headers: headers || {} },
          (message: IncomingMessage) => {
            const chunks: Array<Buffer> = [];

            message.on("data", (chunk: Buffer) => {
              chunks.push(chunk);
            });

            message.on("end", () => {
              const body: Buffer = Buffer.concat(chunks);

              resolve({
                status: message.statusCode || 0,
                contentType: String(message.headers["content-type"] || ""),
                cacheControl: String(message.headers["cache-control"] || ""),
                etag: String(message.headers["etag"] || ""),
                body,
                text: body.toString("utf8"),
              });
            });
          },
        );

        request.on("error", reject);
      },
    );
  };

  describe("mount point", () => {
    test("is the path the views hard-code", () => {
      /*
       * Changing this constant without changing every .ejs that references it
       * breaks every server-rendered page at once, so it is pinned literally.
       */
      expect(VendorAssetsRoute).toBe("/oneuptime-assets");
    });

    test("resolves to a directory that ships with Common", () => {
      expect(fs.existsSync(VendorAssetsPath)).toBe(true);
      expect(fs.statSync(VendorAssetsPath).isDirectory()).toBe(true);
      expect(
        VendorAssetsPath.endsWith(path.join("Server", "Static", "Vendor")),
      ).toBe(true);
    });
  });

  describe("tailwind", () => {
    test("serves the Play CDN build", async () => {
      const asset: AssetResponse = await getAsset(
        "/oneuptime-assets/tailwind/tailwind-3.4.5.js",
      );

      expect(asset.status).toBe(200);
      expect(asset.contentType).toContain("javascript");
      expect(asset.body.byteLength).toBeGreaterThan(100000);
    });

    test("is the only copy in the tree", () => {
      /*
       * Each of the five frontends used to commit its own byte-identical copy
       * of this 684 KB file. They now get it copied in at build time from the
       * one here, so a committed copy reappearing means someone has re-created
       * the drift - two builds of Tailwind on one deployment, where a class
       * renders in the dashboard and silently does nothing in the docs.
       *
       * Checked against git rather than the filesystem, because the build
       * output is expected to be sitting there in a working tree that has run
       * one; it is gitignored.
       */
      const tracked: string = childProcess
        .execFileSync("git", ["ls-files", "--", "*tailwind-3.4.5.js"], {
          cwd: REPOSITORY_ROOT,
          encoding: "utf8",
        })
        .trim();

      expect(tracked.split("\n").filter(Boolean)).toEqual([
        "packages/Common/Server/Static/Vendor/tailwind/tailwind-3.4.5.js",
      ]);
    });
  });

  describe("the frontend build's copy of tailwind", () => {
    /*
     * The SPAs keep loading it from their own origin - /dashboard/assets/js/...
     * - rather than through the shared mount. Their index.ejs is unchanged and
     * their URLs are unchanged; only where the bytes come from moved. Anything
     * else would have meant editing five index.ejs files and betting the
     * product's entire styling on getting all five right.
     */
    const esbuildConfig: string = fs.readFileSync(
      path.resolve(__dirname, "..", "..", "..", "UI", "esbuild-config.js"),
      "utf8",
    );

    test("runs for every service, on both build and watch", () => {
      /* Once in build(), once in watch(), plus the definition. */
      expect(esbuildConfig.match(/copyTailwindAsset\(/g)?.length).toBe(3);
    });

    test("reads it from the one vendored copy", () => {
      expect(esbuildConfig).toContain('"Static"');
      expect(esbuildConfig).toContain('"Vendor"');
      expect(esbuildConfig).toContain(
        'TAILWIND_FILENAME = "tailwind-3.4.5.js"',
      );
    });

    test("writes it to the path each index.ejs asks for", () => {
      expect(esbuildConfig).toContain('"assets/js"');

      const appRoot: string = path.join(
        REPOSITORY_ROOT,
        "packages",
        "App",
        "FeatureSet",
      );

      for (const [service, routePrefix] of [
        ["Dashboard", "dashboard"],
        ["Accounts", "accounts"],
        ["AdminDashboard", "admin"],
        ["StatusPage", "status-page"],
        ["PublicDashboard", "public-dashboard"],
      ]) {
        const indexView: string = fs.readFileSync(
          path.join(appRoot, service as string, "views", "index.ejs"),
          "utf8",
        );

        expect([
          service,
          indexView.includes(`/${routePrefix}/assets/js/tailwind-3.4.5.js`),
        ]).toEqual([service, true]);
      }
    });

    test("is gitignored, so the build output cannot be committed back", () => {
      const gitignore: string = fs.readFileSync(
        path.join(REPOSITORY_ROOT, ".gitignore"),
        "utf8",
      );

      expect(gitignore).toContain("**/public/assets/js/tailwind-3.4.5.js");
    });
  });

  describe("highlight.js", () => {
    test("serves the core bundle", async () => {
      const asset: AssetResponse = await getAsset(
        "/oneuptime-assets/highlight/highlight.min.js",
      );

      expect(asset.status).toBe(200);
      expect(asset.contentType).toContain("javascript");
      /* The global the view scripts call highlightAll() on. */
      expect(asset.text).toContain("hljs");
    });

    for (const style of ["vs2015", "github-dark"]) {
      test(`serves the ${style} theme`, async () => {
        const asset: AssetResponse = await getAsset(
          `/oneuptime-assets/highlight/styles/${style}.min.css`,
        );

        expect(asset.status).toBe(200);
        expect(asset.contentType).toContain("text/css");
        expect(asset.text).toContain(".hljs");
      });
    }

    test("ships every grammar the API reference loads eagerly", async () => {
      /*
       * These are <script> tags in the API reference head, not a lazy map, so a
       * missing file is a 404 on every page of the reference.
       */
      const eager: Array<string> = [
        "python",
        "go",
        "java",
        "csharp",
        "php",
        "ruby",
        "rust",
        "powershell",
        "bash",
        "json",
        "javascript",
        "typescript",
      ];

      for (const language of eager) {
        const asset: AssetResponse = await getAsset(
          `/oneuptime-assets/highlight/languages/${language}.min.js`,
        );

        expect([language, asset.status]).toEqual([language, 200]);
      }
    });

    test("does not ship an hcl grammar, because highlight.js has none", () => {
      /*
       * Guards the langMap edit in the docs head: re-adding 'hcl' would put
       * back a request that 404s. If highlight.js ever ships one, this test is
       * the place that says so.
       */
      expect(
        fs.existsSync(
          path.join(VendorAssetsPath, "highlight", "languages", "hcl.min.js"),
        ),
      ).toBe(false);
    });
  });

  describe("brand images", () => {
    /*
     * https://github.com/OneUptime/oneuptime/issues/3457 - the on-call
     * acknowledge page and the SSO message page render out of the App
     * container and asked for /img/3-transparent.svg, which only the Home
     * container serves. nginx sends "/" to App on every install with billing
     * off, so the logo 404'd and the page showed a broken image.
     */
    test("resolves to a directory that ships with Common", () => {
      expect(fs.existsSync(BrandAssetsPath)).toBe(true);
      expect(fs.statSync(BrandAssetsPath).isDirectory()).toBe(true);
      expect(
        BrandAssetsPath.endsWith(path.join("Server", "Static", "Brand")),
      ).toBe(true);
    });

    test("the logo URL is under the prefix every service mounts", () => {
      expect(OneUptimeLogoUrl).toBe(
        "/oneuptime-assets/brand/oneuptime-logo.svg",
      );
      expect(OneUptimeLogoUrl.startsWith(`${VendorAssetsRoute}/`)).toBe(true);
    });

    test("serves the OneUptime logo as an SVG", async () => {
      const asset: AssetResponse = await getAsset(OneUptimeLogoUrl);

      expect(asset.status).toBe(200);
      expect(asset.contentType).toContain("image/svg+xml");
      expect(asset.text).toContain("<svg");
      expect(asset.body.byteLength).toBeGreaterThan(1000);
    });

    test("serves OneUptime's wordmark for a dark page, beside the light one", async () => {
      const asset: AssetResponse = await getAsset(OneUptimeDarkLogoUrl);

      expect(OneUptimeDarkLogoUrl).toBe(
        "/oneuptime-assets/brand/oneuptime-logo-dark.svg",
      );
      expect(asset.status).toBe(200);
      expect(asset.contentType).toContain("image/svg+xml");
      expect(asset.text).toContain("<svg");
      expect(asset.text).toContain('fill="#f8fafc"');
      expect(asset.text).not.toContain("#121212");
    });

    test("serves the contrast-safe Up favicon as a self-contained SVG", async () => {
      const asset: AssetResponse = await getAsset(OneUptimeFaviconUrl);

      expect(asset.status).toBe(200);
      expect(asset.contentType).toContain("image/svg+xml");
      expect(asset.text).toContain('viewBox="0 0 375 375"');
      expect(asset.text).toContain(
        '<rect width="375" height="375" rx="72" fill="#121212"',
      );
      expect(asset.text).toContain('fill="#ffffff"');
      expect(asset.text).toContain('fill="#7ed957"');
      expect(asset.text.match(/<path\b/g)).toHaveLength(2);
      expect(asset.text).not.toContain("<text");
      expect(asset.text).not.toBe(INDEX_PAGE);
    });

    test("does not answer with the index page", () => {
      /*
       * The failure mode that looks like success: a catch-all mounted ahead of
       * the asset route hands back HTML with a 200, and an <img> pointed at it
       * still renders broken.
       */
      return getAsset(OneUptimeLogoUrl).then((asset: AssetResponse) => {
        expect(asset.text).not.toBe(INDEX_PAGE);
        expect(asset.contentType).not.toContain("text/html");
      });
    });

    test("is byte-identical to the copy the frontends and Home already ship", () => {
      /*
       * Three copies of one file is not ideal, but a logo that silently drifts
       * between the marketing site and the acknowledge page is worse. This is
       * the test that says so.
       */
      const served: Buffer = fs.readFileSync(
        path.join(BrandAssetsPath, "oneuptime-logo.svg"),
      );

      const copies: Array<string> = [
        path.join(
          REPOSITORY_ROOT,
          "packages",
          "Common",
          "UI",
          "Images",
          "logos",
          "OneUptimeSVG",
          "3-transparent.svg",
        ),
        path.join(
          REPOSITORY_ROOT,
          "packages",
          "Home",
          "Static",
          "img",
          "3-transparent.svg",
        ),
      ];

      let compared: number = 0;

      for (const copy of copies) {
        if (!fs.existsSync(copy)) {
          continue;
        }

        compared++;
        expect(fs.readFileSync(copy).equals(served)).toBe(true);
      }

      expect(compared).toBe(copies.length);
    });

    test("revalidates rather than caching for a year", async () => {
      /*
       * The filename carries no version, unlike tailwind's, so a rebrand must
       * not be stuck behind a year-old cache entry.
       */
      const asset: AssetResponse = await getAsset(OneUptimeLogoUrl);

      expect(asset.cacheControl).toContain("max-age=3600");
    });

    test("a brand file that does not exist is a 404, not a page", async () => {
      const asset: AssetResponse = await getAsset(
        "/oneuptime-assets/brand/no-such-logo.svg",
      );

      expect(asset.status).toBe(404);
      expect(asset.text).not.toBe(INDEX_PAGE);
    });

    test("a path that escapes the brand directory is refused", async () => {
      const asset: AssetResponse = await getAsset(
        "/oneuptime-assets/brand/../../package.json",
      );

      expect(asset.text).not.toContain("@oneuptime/common");
    });
  });

  describe("fonts", () => {
    const INTER_SUBSETS_DIRECTORY: string = path.join(
      VendorAssetsPath,
      "fonts",
      "inter",
    );
    const ARABIC_SCRIPT_FONT_DIRECTORY: string = path.join(
      VendorAssetsPath,
      "fonts",
      "vazirmatn",
    );

    test("serves each of Inter's subsets as a woff2, kept a year and never asked for again (#12399)", async () => {
      const subsets: Array<string> = fs.readdirSync(INTER_SUBSETS_DIRECTORY);

      expect(subsets.length).toBeGreaterThan(5);
      expect(IMMUTABLE_CACHE_CONTROL).toBe(
        "public, max-age=31536000, immutable",
      );

      for (const name of subsets) {
        const asset: AssetResponse = await getAsset(
          `/oneuptime-assets/fonts/inter/${name}`,
        );

        expect({
          name,
          status: asset.status,
          contentType: asset.contentType,
          cacheControl: asset.cacheControl,
          sameFile: asset.body.equals(
            fs.readFileSync(path.join(INTER_SUBSETS_DIRECTORY, name)),
          ),
        }).toEqual({
          name,
          status: 200,
          contentType: "font/woff2",
          cacheControl: IMMUTABLE_CACHE_CONTROL,
          sameFile: true,
        });
      }
    });

    test("serves Vazirmatn, Inter's Arabic-script face, from one file named for its content, kept a year and never asked for again (#12653)", async () => {
      const files: Array<string> = fs.readdirSync(ARABIC_SCRIPT_FONT_DIRECTORY);

      expect(files).toHaveLength(1);

      const asset: AssetResponse = await getAsset(
        `/oneuptime-assets/fonts/vazirmatn/${files[0]!}`,
      );

      expect({
        status: asset.status,
        contentType: asset.contentType,
        cacheControl: asset.cacheControl,
        sameFile: asset.body.equals(
          fs.readFileSync(path.join(ARABIC_SCRIPT_FONT_DIRECTORY, files[0]!)),
        ),
      }).toEqual({
        status: 200,
        contentType: "font/woff2",
        cacheControl: IMMUTABLE_CACHE_CONTROL,
        sameFile: true,
      });
    });

    test("the fonts not named for their content are kept a year, as before, but asked for again after it", async () => {
      for (const name of ["InterVariable.woff2"]) {
        const asset: AssetResponse = await getAsset(
          `/oneuptime-assets/fonts/${name}`,
        );

        expect([name, asset.status, asset.cacheControl]).toEqual([
          name,
          200,
          "public, max-age=31536000",
        ]);
      }
    });

    test("a subset the folder does not have is a 404, not a page", async () => {
      for (const address of [
        "/oneuptime-assets/fonts/inter/inter-latin.0000000000.woff2",
        "/oneuptime-assets/fonts/vazirmatn/vazirmatn-arabic.0000000000.woff2",
        // Vazirmatn's address before it was named for its content.
        "/oneuptime-assets/fonts/VazirmatnArabicVariable.woff2",
      ]) {
        const asset: AssetResponse = await getAsset(address);

        expect([address, asset.status]).toEqual([address, 404]);
        expect(asset.text).not.toBe(INDEX_PAGE);
        expect(asset.cacheControl).not.toContain("immutable");
      }
    });

    test("only a subset's own name is made immutable", () => {
      const immutableFor: (filePath: string) => boolean = (
        filePath: string,
      ): boolean => {
        const headers: Map<string, string> = new Map<string, string>();

        setVendorAssetHeaders(
          {
            setHeader: (name: string, value: string): void => {
              headers.set(name, value);
            },
          } as unknown as ExpressResponse,
          filePath,
        );

        return headers.get("Cache-Control") === IMMUTABLE_CACHE_CONTROL;
      };

      for (const filePath of [
        path.join(INTER_SUBSETS_DIRECTORY, "inter-latin.ef869de818.woff2"),
        path.join(
          INTER_SUBSETS_DIRECTORY,
          "inter-cyrillic-ext.7ef2c8dfb3.woff2",
        ),
        "C:\\OneUptime\\Vendor\\fonts\\inter\\inter-greek.9f8beeff07.woff2",
        // Vazirmatn's one file (#12653).
        path.join(
          ARABIC_SCRIPT_FONT_DIRECTORY,
          "vazirmatn-arabic.84a382e46c.woff2",
        ),
        "C:\\OneUptime\\Vendor\\fonts\\vazirmatn\\vazirmatn-arabic.84a382e46c.woff2",
      ]) {
        expect([filePath, immutableFor(filePath)]).toEqual([filePath, true]);
      }

      for (const filePath of [
        // The source, the Arabic face and every other vendored file.
        path.join(VendorAssetsPath, "fonts", "InterVariable.woff2"),
        path.join(VendorAssetsPath, "fonts", "VazirmatnArabicVariable.woff2"),
        path.join(VendorAssetsPath, "tailwind", "tailwind-3.4.5.js"),
        // Names that are not a subset's.
        path.join(INTER_SUBSETS_DIRECTORY, "inter-latin.woff2"),
        path.join(INTER_SUBSETS_DIRECTORY, "inter-latin.EF869DE818.woff2"),
        path.join(INTER_SUBSETS_DIRECTORY, "inter-latin.ef869de818.woff2.map"),
        path.join(VendorAssetsPath, "fonts", "inter-latin.ef869de818.woff2"),
        /*
         * Names that are not Vazirmatn's: no hash, another case, another
         * script, another folder.
         */
        path.join(ARABIC_SCRIPT_FONT_DIRECTORY, "vazirmatn-arabic.woff2"),
        path.join(
          ARABIC_SCRIPT_FONT_DIRECTORY,
          "vazirmatn-arabic.84A382E46C.woff2",
        ),
        path.join(
          ARABIC_SCRIPT_FONT_DIRECTORY,
          "vazirmatn-latin.84a382e46c.woff2",
        ),
        path.join(INTER_SUBSETS_DIRECTORY, "vazirmatn-arabic.84a382e46c.woff2"),
        path.join(
          VendorAssetsPath,
          "fonts",
          "vazirmatn-arabic.84a382e46c.woff2",
        ),
      ]) {
        expect([filePath, immutableFor(filePath)]).toEqual([filePath, false]);
      }

      expect(
        INTER_SUBSET_FILE_PATTERN.test("inter-latin.ef869de818.woff2"),
      ).toBe(false);
      expect(
        ARABIC_SCRIPT_FONT_FILE_PATTERN.test(
          "vazirmatn-arabic.84a382e46c.woff2",
        ),
      ).toBe(false);
    });

    test("is the only Inter: the docs and the API reference ship no copy of their own", () => {
      const appRoot: string = path.resolve(
        __dirname,
        "..",
        "..",
        "..",
        "..",
        "App",
      );

      expect(
        fs.existsSync(
          path.join(VendorAssetsPath, "fonts", "InterVariable.woff2"),
        ),
      ).toBe(true);

      for (const service of ["Docs", "APIReference"]) {
        const copy: string = path.join(
          appRoot,
          "FeatureSet",
          service,
          "Static",
          "fonts",
          "InterVariable.woff2",
        );

        expect([service, fs.existsSync(copy)]).toEqual([service, false]);
      }
    });
  });

  describe("mermaid", () => {
    /*
     * The URL path of every module the entry reaches, statically or through
     * import(), fetched through the real mount. Each is the file a browser
     * would ask for next, so a gap here is a diagram that never draws.
     */
    type ModuleGraph = Map<string, AssetResponse>;

    let graphPromise: Promise<ModuleGraph> | null = null;

    const getModuleGraph: () => Promise<ModuleGraph> =
      (): Promise<ModuleGraph> => {
        if (!graphPromise) {
          graphPromise = (async (): Promise<ModuleGraph> => {
            const graph: ModuleGraph = new Map<string, AssetResponse>();
            const queue: Array<string> = [MermaidEntryUrl];

            while (queue.length > 0) {
              const urlPath: string = queue.shift() as string;

              if (graph.has(urlPath)) {
                continue;
              }

              const asset: AssetResponse = await getAsset(urlPath);
              graph.set(urlPath, asset);

              for (const specifier of relativeImportsOf(asset.text)) {
                queue.push(
                  new URL(specifier, `http://localhost${urlPath}`).pathname,
                );
              }
            }

            return graph;
          })();
        }

        return graphPromise;
      };

    test("is the URL the docs and the blog import", () => {
      /*
       * The docs' diagram script (App/FeatureSet/Docs/Static/js/diagrams.js)
       * and the blog's Post.ejs hard-code it, so it is pinned literally:
       * renaming the entry without editing both is every diagram gone at once.
       */
      expect(MermaidEntryUrl).toBe("/oneuptime-assets/mermaid/mermaid.mjs");
    });

    test("is served from where the build script writes it", () => {
      expect(MermaidBuildPath).toBe(MERMAID_BROWSER_BUILD_DIRECTORY);
      expect(MermaidEntryFilename).toBe(MERMAID_BROWSER_ENTRY);
      expect(
        fs.existsSync(path.join(MermaidBuildPath, MermaidEntryFilename)),
      ).toBe(true);
    });

    test("is neither a committed copy nor one of mermaid's prebuilt bundles", () => {
      expect(fs.existsSync(path.join(VendorAssetsPath, "mermaid"))).toBe(false);
    });

    test("serves the entry as JavaScript", async () => {
      const asset: AssetResponse = await getAsset(MermaidEntryUrl);

      expect(asset.status).toBe(200);
      expect(asset.contentType).toContain("javascript");
      expect(asset.text).toMatch(/\bexport\s*\{/);
      expect(relativeImportsOf(asset.text).length).toBeGreaterThan(5);
    });

    test("serves every module the entry reaches, chunks included", async () => {
      const graph: ModuleGraph = await getModuleGraph();
      const problems: Array<string> = [];

      for (const [urlPath, asset] of graph) {
        if (asset.status !== 200) {
          problems.push(`${urlPath}: ${asset.status}`);
        } else if (!asset.contentType.includes("javascript")) {
          problems.push(`${urlPath}: ${asset.contentType}`);
        }

        if (!urlPath.startsWith(`${VendorAssetsRoute}/mermaid/`)) {
          problems.push(`${urlPath}: outside the mount`);
        }
      }

      expect(problems).toEqual([]);
      /*
       * A floor, not a pin - the chunking changes with mermaid releases. It is
       * here so a regex that stopped matching cannot pass as a walk of one.
       */
      expect(graph.size).toBeGreaterThan(50);
    });

    test("runs one katex, the one npm installed for Common", async () => {
      const graph: ModuleGraph = await getModuleGraph();
      const withKatex: Array<[string, AssetResponse]> = [...graph].filter(
        ([, asset]: [string, AssetResponse]): boolean => {
          return asset.text.includes(KATEX_MARKER);
        },
      );

      expect(withKatex).toHaveLength(1);

      const [katexPath, katexChunk] = withKatex[0] as [string, AssetResponse];

      // Its own chunk, loaded only for a $$...$$ label.
      expect(katexPath).toMatch(/\/chunks\/katex-[A-Z0-9]+\.mjs$/);
      expect(katexChunk.text).toContain(`"${INSTALLED_KATEX_VERSION}"`);
    });

    test("refuses mermaid's prebuilt bundles", async () => {
      /*
       * Each of these embeds its own copies of mermaid's dependencies. The
       * chunk names are real ones from the installed package, so this is a
       * refusal and not a typo.
       */
      const distChunks: string = path.join(
        path.dirname(require.resolve("mermaid/package.json")),
        "dist",
        "chunks",
        "mermaid.esm.min",
      );
      const prebuiltChunk: string = fs
        .readdirSync(distChunks)
        .find((file: string): boolean => {
          return file.endsWith(".mjs");
        }) as string;

      for (const prebuilt of [
        "mermaid.min.js",
        "mermaid.js",
        "mermaid.esm.min.mjs",
        "mermaid.esm.mjs",
        `chunks/mermaid.esm.min/${prebuiltChunk}`,
        "mermaid.core.mjs",
      ]) {
        const asset: AssetResponse = await getAsset(
          `${VendorAssetsRoute}/mermaid/${prebuilt}`,
        );

        expect([prebuilt, asset.status]).toEqual([prebuilt, 404]);
        expect(asset.text).not.toBe(INDEX_PAGE);
      }
    });

    test("answers only paths the build has, exactly", async () => {
      for (const notInBuild of [
        "mermaid.d.ts",
        "mermaid.mjs.map",
        "package.json",
        "chunks/",
        "chunks/../mermaid.mjs",
        "Mermaid.mjs",
        "chunks/katex.mjs",
      ]) {
        const asset: AssetResponse = await getAsset(
          `${VendorAssetsRoute}/mermaid/${notInBuild}`,
        );

        expect([notInBuild, asset.status]).toEqual([notInBuild, 404]);
        expect(asset.text).not.toBe(INDEX_PAGE);
      }
    });

    /*
     * Each build leaves a file in the directory it builds into, so that a
     * later build knows the directory as its own (#7568). It sits beside
     * the entry, and is never served.
     */
    test("never serves the file a build leaves in its directory", async () => {
      const marker: string = ".oneuptime-mermaid-build";

      expect(fs.existsSync(path.join(MermaidBuildPath, marker))).toBe(true);

      const asset: AssetResponse = await getAsset(
        `${VendorAssetsRoute}/mermaid/${marker}`,
      );

      expect(asset.status).toBe(404);
      expect(asset.text).not.toBe(INDEX_PAGE);
    });

    test("answers a repeat request with 304 when the browser has it", async () => {
      const first: AssetResponse = await getAsset(MermaidEntryUrl);

      expect(first.etag).not.toBe("");

      const repeat: AssetResponse = await getAsset(MermaidEntryUrl, {
        "If-None-Match": first.etag,
      });

      expect(repeat.status).toBe(304);
      expect(repeat.body.length).toBe(0);
    });
  });

  describe("caching", () => {
    test("marks the version-named assets immutable", async () => {
      const asset: AssetResponse = await getAsset(
        "/oneuptime-assets/tailwind/tailwind-3.4.5.js",
      );

      expect(asset.cacheControl).toContain("max-age=31536000");
    });

    test("keeps the year on mermaid's content-hashed chunks", async () => {
      const entry: AssetResponse = await getAsset(MermaidEntryUrl);
      const chunk: string | undefined = relativeImportsOf(entry.text).find(
        (specifier: string): boolean => {
          return specifier.startsWith("./chunks/");
        },
      );

      expect(chunk).toBeDefined();

      const asset: AssetResponse = await getAsset(
        new URL(chunk as string, `http://localhost${MermaidEntryUrl}`).pathname,
      );

      expect(asset.status).toBe(200);
      expect(asset.cacheControl).toBe("public, max-age=31536000");
    });

    test("does not give mermaid's stable entry a year", async () => {
      /*
       * mermaid.mjs keeps its name across releases while every chunk it
       * imports is content-hashed. Cached for a year, a visitor who came back
       * after a mermaid upgrade would keep replaying an entry that asks for
       * chunk filenames the upgrade replaced - and every diagram would stay
       * broken for that one person until the entry aged out.
       */
      const asset: AssetResponse = await getAsset(MermaidEntryUrl);

      expect(asset.status).toBe(200);
      expect(asset.cacheControl.includes("max-age=31536000")).toBe(false);
      expect(asset.cacheControl).toBe("public, max-age=3600");
    });
  });

  describe("anything the mount does not have", () => {
    /*
     * These three all used to fall through to whatever was registered next.
     * In the App container that is the dashboard's SPA catch-all, which answers
     * HTTP 200 with text/html - so a missing stylesheet came back as a page, a
     * <script> handed HTML fired onload rather than onerror, and the docs' lazy
     * grammar loader counted it as a success. A 404 is the whole point.
     */
    test("a grammar that was never vendored is a 404, not the index page", async () => {
      const asset: AssetResponse = await getAsset(
        "/oneuptime-assets/highlight/languages/no-such-grammar.min.js",
      );

      expect(asset.status).toBe(404);
      expect(asset.text).not.toBe(INDEX_PAGE);
    });

    test("a directory is a 404 rather than a listing or the index page", async () => {
      const asset: AssetResponse = await getAsset(
        "/oneuptime-assets/highlight/languages/",
      );

      expect(asset.status).toBe(404);
      expect(asset.text).not.toBe(INDEX_PAGE);
    });

    test("the bare mount point is a 404", async () => {
      const asset: AssetResponse = await getAsset("/oneuptime-assets/");

      expect(asset.status).toBe(404);
      expect(asset.text).not.toBe(INDEX_PAGE);
    });

    test("a path that escapes the vendor directory is refused", async () => {
      const asset: AssetResponse = await getAsset(
        "/oneuptime-assets/../../package.json",
      );

      expect(asset.text).not.toContain("@oneuptime/common");
    });
  });
});

describe("when the vendored directory is missing from the image", () => {
  /*
   * The failure this guards is subtle: the early return that used to sit here
   * skipped the terminating 404 along with the static mount, so a build that
   * shipped without Common/Server/Static/Vendor answered every asset request
   * with the dashboard's index page at HTTP 200 - and looked, from the outside,
   * like it was working.
   */
  let server: Server;
  let port: number;

  beforeAll(async () => {
    jest.resetModules();

    jest.doMock("fs", () => {
      const actual: typeof fs = jest.requireActual("fs") as typeof fs;

      return {
        ...actual,
        existsSync: (candidate: string): boolean => {
          if (candidate === VendorAssetsPath) {
            return false;
          }

          return actual.existsSync(candidate);
        },
      };
    });

    /*
     * Re-imported after doMock so the module evaluates against the stubbed fs.
     * A dynamic import, not the static one at the top of the file - that
     * instance was built before the mock existed and still sees the real
     * directory.
     */
    const mountWithoutVendorDirectory: MountVendorAssetsFunction = (
      (await import("../../../Server/Utils/VendorAssets")) as {
        default: MountVendorAssetsFunction;
      }
    ).default;

    const app: ReturnType<typeof createExpressApp> = createExpressApp();

    mountWithoutVendorDirectory(app);

    app.get("/*", (_request: unknown, response: { send: GenericSendBody }) => {
      return response.send(INDEX_PAGE);
    });

    server = createServer(app);

    await new Promise<void>((resolve: () => void) => {
      server.listen(0, "127.0.0.1", resolve);
    });

    port = (server.address() as AddressInfo).port;
  });

  afterAll(async () => {
    jest.dontMock("fs");
    jest.resetModules();

    await new Promise<void>((resolve: () => void) => {
      server.close(() => {
        resolve();
      });
    });
  });

  test("still refuses the request rather than handing back a page", async () => {
    const status: number = await new Promise<number>(
      (resolve: (value: number) => void, reject: (reason: Error) => void) => {
        const request: http.ClientRequest = http.get(
          {
            host: "127.0.0.1",
            port,
            path: "/oneuptime-assets/tailwind/tailwind-3.4.5.js",
          },
          (message: IncomingMessage) => {
            message.resume();
            resolve(message.statusCode || 0);
          },
        );

        request.on("error", reject);
      },
    );

    expect(status).toBe(404);
  });
});

describe("every service mounts the vendored assets", () => {
  /*
   * Read rather than executed: importing StartServer creates the app, wires
   * the common API and registers a shutdown handler. What matters here is only
   * that the mount happens, and that it happens early - a frontend service
   * answers "/*" with its index page, so a mount registered after that would
   * hand the browser HTML with a 200 for every stylesheet it asked for. That
   * is worse than a 404, because nothing logs it.
   */
  const startServerSource: string = fs.readFileSync(
    path.resolve(
      __dirname,
      "..",
      "..",
      "..",
      "Server",
      "Utils",
      "StartServer.ts",
    ),
    "utf8",
  );

  test("imports the mount from VendorAssets", () => {
    expect(startServerSource).toContain(
      'import mountVendorAssets from "./VendorAssets";',
    );
  });

  test("calls it during init", () => {
    expect(startServerSource).toContain("mountVendorAssets(app);");
  });

  test("calls it before the frontend static mount and the catch-all", () => {
    const mountIndex: number = startServerSource.indexOf(
      "mountVendorAssets(app);",
    );
    const frontendStaticIndex: number = startServerSource.indexOf(
      'ExpressStatic("/usr/src/app/public")',
    );
    const catchAllIndex: number = startServerSource.indexOf(
      '["/*", `/${appName}/*`]',
    );

    expect(mountIndex).toBeGreaterThan(-1);
    expect(frontendStaticIndex).toBeGreaterThan(-1);
    expect(catchAllIndex).toBeGreaterThan(-1);

    expect(mountIndex).toBeLessThan(frontendStaticIndex);
    expect(mountIndex).toBeLessThan(catchAllIndex);
  });
});
