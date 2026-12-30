/**
 * @jest-environment node
 */

import { Browser, Tab, findChromium, packagePath, sleep } from "./RealBrowser";
import { SESSION_REPLAY_USER_REF_HEADER } from "Common/Types/Rum/SessionReplay";
import SessionReplayMaskingMode from "Common/Types/Rum/SessionReplayMaskingMode";

declare const __dirname: string;
declare const process: { env: Record<string, string | undefined> };
declare function require(id: string): unknown;

interface FileSystem {
  readFileSync: (file: string, encoding: string) => string;
}

interface PathModule {
  resolve: (...parts: Array<string>) => string;
}

const fs: FileSystem = require("fs") as FileSystem;
const nodePath: PathModule = require("path") as PathModule;

const RUST_SESSION_REPLAY_MOD: string = fs.readFileSync(
  nodePath.resolve(
    __dirname,
    "../../../../../rust/crates/ou-ingest/src/session_replay/mod.rs",
  ),
  "utf8",
);

function readRustStrConst(name: string): string {
  const match: RegExpMatchArray | null = RUST_SESSION_REPLAY_MOD.match(
    new RegExp(`pub const ${name}: &str =\\s*"([^"]+)";`),
  );

  if (!match?.[1]) {
    throw new Error(`Missing Rust constant ${name} in session_replay/mod.rs`);
  }

  return match[1];
}

const SESSION_REPLAY_CONFIG_CACHE_CONTROL: string = readRustStrConst(
  "SESSION_REPLAY_CONFIG_CACHE_CONTROL",
);
const SESSION_REPLAY_CONFIG_NO_STORE: string = readRustStrConst(
  "SESSION_REPLAY_CONFIG_NO_STORE",
);
const SESSION_REPLAY_CONFIG_VARY: string = readRustStrConst(
  "SESSION_REPLAY_CONFIG_VARY",
);

function getSessionReplayConfigCacheControl(answer: {
  recorderKind: string;
  hasUserRef: boolean;
  enabled: boolean;
  directive: string;
  isTargeted: boolean;
  recorderArtifactHash: string | null | undefined;
}): string {
  const isKept: boolean =
    answer.recorderKind === "dom" &&
    !answer.hasUserRef &&
    answer.enabled &&
    answer.directive === "continue" &&
    !answer.isTargeted &&
    Boolean(answer.recorderArtifactHash);

  return isKept
    ? SESSION_REPLAY_CONFIG_CACHE_CONTROL
    : SESSION_REPLAY_CONFIG_NO_STORE;
}

/*
 * Issue #12450, in a real Chromium: does the browser keep the policy the
 * way the server's headers say, for the loader's own cross-origin fetch?
 *
 * The site and the OneUptime origin are two servers, so the policy fetch
 * is what it is on a customer's page: cross-origin, preflighted for its
 * token header, without credentials, answered with the Vary list and the
 * Cache-Control the config endpoint sends - computed here by the same
 * getSessionReplayConfigCacheControl the endpoint calls. The loader is
 * bundled from source as the build bundles it; the recorder it loads is a
 * stand-in that says which build it is.
 *
 * jsdom has no HTTP cache, so this is the only place the loader's fetch
 * meets one. It needs a Chromium (CI installs Playwright's; see
 * findChromium) and is skipped where there is none, except on CI.
 */

interface EsbuildModule {
  build: (options: Record<string, unknown>) => Promise<{
    outputFiles: Array<{ text: string }>;
  }>;
}

interface BuildConfigModule {
  createCommonRumInlinePlugin: () => unknown;
}

interface IncomingMessage {
  url?: string;
  method?: string;
  headers: Record<string, string | Array<string> | undefined>;
}

interface ServerResponse {
  writeHead: (status: number, headers: Record<string, string>) => void;
  end: (body?: string) => void;
}

interface Server {
  listen: (port: number, host: string, callback: () => void) => void;
  address: () => { port: number };
  close: () => void;
}

interface HttpModule {
  createServer: (
    handler: (request: IncomingMessage, response: ServerResponse) => void,
  ) => Server;
}

interface Hash {
  update: (text: string) => Hash;
  digest: (encoding: string) => string;
}

interface CryptoModule {
  createHash: (algorithm: string) => Hash;
}

const http: HttpModule = require("http") as HttpModule;
const crypto: CryptoModule = require("crypto") as CryptoModule;

const PACKAGE_ROOT: string = packagePath(__dirname, "..");
const BROWSER: string | null = findChromium();

const CONFIG_PATH: string = "/telemetry/session-replay/v1/config";
const BUILD_A: string = "BuildA0123456789";
const BUILD_B: string = "BuildB0123456789";
const IMMUTABLE: string = "public, max-age=31536000, immutable";

/* What a request header said, as one string ("" when it was not sent). */
function header(request: IncomingMessage, name: string): string {
  const value: string | Array<string> | undefined = request.headers[name];

  return Array.isArray(value) ? value.join(", ") : value || "";
}

function serve(
  handler: (request: IncomingMessage, response: ServerResponse) => void,
): Promise<{ server: Server; origin: string }> {
  const server: Server = http.createServer(handler);

  return new Promise(
    (resolve: (value: { server: Server; origin: string }) => void): void => {
      server.listen(0, "127.0.0.1", (): void => {
        resolve({
          server: server,
          origin: `http://127.0.0.1:${server.address().port}`,
        });
      });
    },
  );
}

/* The stand-in recorder of one build: it records which build started. */
function artifactOf(build: string): string {
  return (
    `/* recorder build ${build} */ window.OneUptimeReplay = { bootstrap: ` +
    "function (options, config) { (window.__booted = window.__booted || [])" +
    ".push(config.recorderArtifactHash); } };"
  );
}

function integrityOf(source: string): string {
  return `sha384-${crypto.createHash("sha384").update(source).digest("base64")}`;
}

/* One request the OneUptime origin was sent, and what it answered. */
interface IngestRequest {
  method: string;
  path: string;
  userRef: string;
  ifNoneMatch: string;
  status: number;
}

/*
 * The OneUptime origin: the policy, as the config endpoint answers a web
 * page, the recorder by content hash, and CORS as the cors middleware
 * answers it (any origin, the request's headers allowed, preflights kept
 * for a day).
 */
class Ingest {
  public readonly requests: Array<IngestRequest> = [];
  public origin: string = "";

  // The build this origin serves now; an upgrade changes it.
  public build: string = BUILD_A;

  // How the recorder build is answered; immutable, as the endpoint does.
  public artifactCacheControl: string = IMMUTABLE;

  // The policy's max-age, for a test that cannot wait out the minute.
  public maxAgeSeconds: number | null = null;

  private server: Server | null = null;

  public async start(): Promise<void> {
    const started: { server: Server; origin: string } = await serve(
      (request: IncomingMessage, response: ServerResponse): void => {
        this.answer(request, response);
      },
    );

    this.server = started.server;
    this.origin = started.origin;
  }

  public close(): void {
    this.server?.close();
  }

  public policyRequests(): Array<IngestRequest> {
    return this.requests.filter((request: IngestRequest): boolean => {
      return request.method === "GET" && request.path === CONFIG_PATH;
    });
  }

  public preflights(): Array<IngestRequest> {
    return this.requests.filter((request: IngestRequest): boolean => {
      return request.method === "OPTIONS";
    });
  }

  private answer(request: IncomingMessage, response: ServerResponse): void {
    const method: string = request.method || "GET";
    const path: string = (request.url || "/").split("?")[0] || "/";
    const logged: IngestRequest = {
      method: method,
      path: path,
      userRef: header(request, SESSION_REPLAY_USER_REF_HEADER),
      ifNoneMatch: header(request, "if-none-match"),
      status: 0,
    };

    const reply: (
      status: number,
      headers: Record<string, string>,
      body?: string,
    ) => void = (
      status: number,
      headers: Record<string, string>,
      body?: string,
    ): void => {
      logged.status = status;
      this.requests.push(logged);
      response.writeHead(status, {
        "access-control-allow-origin": "*",
        ...headers,
      });
      response.end(body);
    };

    if (method === "OPTIONS") {
      reply(204, {
        "access-control-allow-methods": "GET,HEAD,PUT,PATCH,POST,DELETE",
        "access-control-allow-headers": header(
          request,
          "access-control-request-headers",
        ),
        "access-control-max-age": "86400",
        vary: "Access-Control-Request-Headers",
        "content-length": "0",
      });
      return;
    }

    if (path === CONFIG_PATH) {
      this.answerPolicy(logged.userRef, logged.ifNoneMatch, reply);
      return;
    }

    if (path === `/telemetry/session-replay/latest/recorder.${this.build}.js`) {
      reply(
        200,
        {
          "content-type": "application/javascript; charset=utf-8",
          "cache-control": this.artifactCacheControl,
        },
        artifactOf(this.build),
      );
      return;
    }

    /* Any other build, as the endpoint answers one it does not have. */
    reply(404, { "cache-control": "no-store" }, "");
  }

  private answerPolicy(
    userRef: string,
    ifNoneMatch: string,
    reply: (
      status: number,
      headers: Record<string, string>,
      body?: string,
    ) => void,
  ): void {
    const body: string = JSON.stringify({
      enabled: true,
      recorderVersion: "latest",
      maskingMode: SessionReplayMaskingMode.MaskAllText,
      consentMode: "NotRequired",
      captureTrigger: "Always",
      samplePercentage: 100,
      maskSelectors: [],
      blockSelectors: [],
      urlAllowlist: [],
      ignoreErrorPatterns: [],
      recordCanvas: false,
      captureUserIdentity: false,
      respectDoNotTrack: true,
      isTargeted: false,
      configEpoch: 1,
      directive: "continue",
      recorderIntegrity: integrityOf(artifactOf(this.build)),
      recorderArtifactHash: this.build,
    });

    let cacheControl: string = getSessionReplayConfigCacheControl({
      recorderKind: "dom",
      hasUserRef: Boolean(userRef),
      enabled: true,
      directive: "continue",
      isTargeted: false,
      recorderArtifactHash: this.build,
    });

    if (this.maxAgeSeconds !== null) {
      cacheControl = cacheControl.replace(
        /max-age=\d+/,
        `max-age=${this.maxAgeSeconds}`,
      );
    }

    const headers: Record<string, string> = {
      "cache-control": cacheControl,
      vary: SESSION_REPLAY_CONFIG_VARY,
    };

    if (cacheControl !== SESSION_REPLAY_CONFIG_NO_STORE) {
      const etag: string = `W/"${crypto
        .createHash("sha256")
        .update(body)
        .digest("base64url")}"`;

      headers["etag"] = etag;

      if (ifNoneMatch.split(",").includes(etag)) {
        reply(304, headers);
        return;
      }
    }

    reply(
      200,
      { ...headers, "content-type": "application/json; charset=utf-8" },
      body,
    );
  }
}

/* The loader, bundled from source as the build bundles it. */
async function bundleLoader(): Promise<string> {
  const esbuild: EsbuildModule = require("esbuild") as EsbuildModule;
  const config: BuildConfigModule = require(
    packagePath(PACKAGE_ROOT, "esbuild.config.js"),
  ) as BuildConfigModule;
  const built: { outputFiles: Array<{ text: string }> } = await esbuild.build({
    entryPoints: [packagePath(PACKAGE_ROOT, "src", "Loader.ts")],
    bundle: true,
    format: "iife",
    platform: "browser",
    target: "es2019",
    write: false,
    plugins: [config.createCommonRumInlinePlugin()],
  });

  return (built.outputFiles[0] as { text: string }).text;
}

const describeInBrowser: jest.Describe =
  BROWSER || process.env["CI"] ? describe : describe.skip;

describeInBrowser(
  "the policy a browser keeps, in a real Chromium (issue #12450)",
  (): void => {
    let browser: Browser | null = null;
    let site: Server | null = null;
    let siteOrigin: string = "";
    let ingest: Ingest | null = null;
    const tabs: Array<Tab> = [];

    /* Each test's pages: the OneUptime origin they load from, and a visitor. */
    const scenarios: Map<string, { host: string; userRef: string | null }> =
      new Map();

    beforeAll(async (): Promise<void> => {
      if (!BROWSER) {
        throw new Error(
          "No Chromium to run in: install Playwright's (npx playwright install chromium) or set CHROME_PATH.",
        );
      }

      const loader: string = await bundleLoader();

      const started: { server: Server; origin: string } = await serve(
        (request: IncomingMessage, response: ServerResponse): void => {
          const path: string = (request.url || "/").split("?")[0] || "/";

          if (path === "/loader.js") {
            response.writeHead(200, {
              "content-type": "text/javascript; charset=utf-8",
            });
            response.end(loader);
            return;
          }

          /* /<scenario>/<page>.html */
          const scenario: { host: string; userRef: string | null } | undefined =
            scenarios.get(path.split("/")[1] || "");

          if (!scenario) {
            response.writeHead(404, { "content-type": "text/plain" });
            response.end("not found");
            return;
          }

          const init: Record<string, unknown> = {
            host: scenario.host,
            token: "replay-token",
            appIdentifier: "storefront-web",
          };

          if (scenario.userRef) {
            init["userRef"] = scenario.userRef;
          }

          response.writeHead(200, {
            "content-type": "text/html; charset=utf-8",
          });
          response.end(
            `<!doctype html><html><head><meta charset="utf-8" />` +
              `<script>window.__ONEUPTIME_SESSION_REPLAY__ = ${JSON.stringify(init)};</script>` +
              `<script src="/loader.js"></script></head>` +
              `<body><h1>${path}</h1></body></html>`,
          );
        },
      );

      site = started.server;
      siteOrigin = started.origin;
      browser = await Browser.launch(BROWSER);
    }, 120000);

    beforeEach(async (): Promise<void> => {
      /* A OneUptime origin of its own per test: nothing kept from another. */
      ingest = new Ingest();
      await ingest.start();
    });

    afterEach(async (): Promise<void> => {
      for (const tab of tabs.splice(0)) {
        await tab.close();
      }

      ingest?.close();
    });

    afterAll((): void => {
      browser?.close();
      site?.close();
    });

    function pagesFor(name: string, userRef: string | null): string {
      scenarios.set(name, {
        host: (ingest as Ingest).origin,
        userRef: userRef,
      });

      return `/${name}`;
    }

    /* The build the page's recorder started as, once it has. */
    function bootedBuild(tab: Tab, path: string): Promise<string> {
      return tab.waitFor<string>(
        `location.pathname === ${JSON.stringify(path)} && ` +
          "Array.isArray(window.__booted) && window.__booted.length === 1 && " +
          "window.__booted[0]",
        `the recorder to start on ${path}`,
      );
    }

    async function open(path: string): Promise<{ tab: Tab; build: string }> {
      const tab: Tab = await Tab.open(
        (browser as Browser).cdp,
        `${siteOrigin}${path}`,
      );

      tabs.push(tab);

      return { tab: tab, build: await bootedBuild(tab, path) };
    }

    /* The visitor follows a link to the next page, in the same tab. */
    async function visit(tab: Tab, path: string): Promise<string> {
      try {
        await tab.evaluate<boolean>(
          `(location.href = ${JSON.stringify(path)}, true)`,
        );
      } catch {
        /* The old document went away under the call; the load goes on. */
      }

      return bootedBuild(tab, path);
    }

    it("a visitor the page does not name: five pages in a minute, one policy request", async (): Promise<void> => {
      const pages: string = pagesFor("anonymous", null);
      const { tab, build } = await open(`${pages}/1.html`);
      const builds: Array<string> = [build];

      for (let page: number = 2; page <= 5; page++) {
        builds.push(await visit(tab, `${pages}/${page}.html`));
      }

      expect(builds).toEqual([BUILD_A, BUILD_A, BUILD_A, BUILD_A, BUILD_A]);

      const ingestAt: Ingest = ingest as Ingest;

      /* Before #12450, five: one per page, each before the recorder could start. */
      expect(ingestAt.policyRequests()).toHaveLength(1);
      expect(ingestAt.policyRequests()[0]?.status).toBe(200);

      /* Kept for a day, so the four pages after the first ask nothing at all. */
      expect(ingestAt.preflights().length).toBeLessThanOrEqual(1);
      expect(SESSION_REPLAY_CONFIG_CACHE_CONTROL).toBe("private, max-age=60");
    }, 60000);

    /*
     * The page names its visitor: each page's policy request may be the one
     * a support agent's "record this user's next session" is waiting for, so
     * none is answered from a cache - not even from the anonymous policy the
     * browser kept a moment before, for the same URL.
     */
    it("a visitor the page names: every page asks, with the reference, and the anonymous policy is never used", async (): Promise<void> => {
      const anonymous: string = pagesFor("before-sign-in", null);
      const named: string = pagesFor("signed-in", "user-42");
      const { tab, build } = await open(`${anonymous}/1.html`);
      const builds: Array<string> = [build];

      for (let page: number = 2; page <= 4; page++) {
        builds.push(await visit(tab, `${named}/${page}.html`));
      }

      expect(builds).toEqual([BUILD_A, BUILD_A, BUILD_A, BUILD_A]);

      const requests: Array<IngestRequest> = (
        ingest as Ingest
      ).policyRequests();

      expect(
        requests.map((request: IngestRequest): string => {
          return request.userRef;
        }),
      ).toEqual(["", "user-42", "user-42", "user-42"]);
    }, 60000);

    /*
     * An upgrade within the minute. The policy the browser kept names build
     * A, which the server no longer has; this browser does not have it either
     * (served no-store here, as when a browser evicted it or never loaded
     * it). The loader asks again past its copy, gets build B and starts it,
     * and the page after that uses the copy the retry put in its place.
     */
    it("an upgrade within the minute: the kept policy's build is gone, and the loader starts the new one", async (): Promise<void> => {
      const ingestAt: Ingest = ingest as Ingest;

      ingestAt.artifactCacheControl = "no-store";

      const pages: string = pagesFor("upgrade", null);
      const { tab, build } = await open(`${pages}/1.html`);

      expect(build).toBe(BUILD_A);

      ingestAt.build = BUILD_B;

      expect(await visit(tab, `${pages}/2.html`)).toBe(BUILD_B);
      expect(await visit(tab, `${pages}/3.html`)).toBe(BUILD_B);

      /* Build A was asked for once more, and was gone. */
      expect(
        ingestAt.requests
          .filter((request: IngestRequest): boolean => {
            return request.path.endsWith(`recorder.${BUILD_A}.js`);
          })
          .map((request: IngestRequest): number => {
            return request.status;
          }),
      ).toEqual([200, 404]);

      /*
       * Two policy requests in three pages: the first, and the retry, which
       * revalidated the kept copy rather than skipping it.
       */
      const policy: Array<IngestRequest> = ingestAt.policyRequests();

      expect(policy).toHaveLength(2);
      expect(policy[1]?.ifNoneMatch).toMatch(/^W\/".+"$/);
      expect(policy[1]?.status).toBe(200);
    }, 60000);

    /*
     * After the minute the browser revalidates; an unchanged policy is a 304
     * with no body, and the loader starts the recorder from the copy it kept.
     */
    it("after the minute: the browser revalidates, a 304 answers, and the kept policy is used", async (): Promise<void> => {
      const ingestAt: Ingest = ingest as Ingest;

      ingestAt.maxAgeSeconds = 1;

      const pages: string = pagesFor("revalidate", null);
      const { tab, build } = await open(`${pages}/1.html`);

      expect(build).toBe(BUILD_A);

      await sleep(2000);

      expect(await visit(tab, `${pages}/2.html`)).toBe(BUILD_A);

      const policy: Array<IngestRequest> = ingestAt.policyRequests();

      expect(
        policy.map((request: IngestRequest): number => {
          return request.status;
        }),
      ).toEqual([200, 304]);
      expect(policy[1]?.ifNoneMatch).toMatch(/^W\/".+"$/);
    }, 60000);
  },
);
