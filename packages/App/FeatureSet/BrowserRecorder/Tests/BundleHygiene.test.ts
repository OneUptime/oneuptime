/*
 * What actually ships.
 *
 * Everything else in this suite tests TypeScript sources. This one runs the
 * real build and inspects the emitted artifacts, because the properties that
 * matter to a customer - "your page does not download a server framework",
 * "the stub is tiny", "the module format is loadable by a plain script tag" -
 * are properties of the bundle, not of the source.
 *
 * The build is invoked as a child process rather than by importing esbuild
 * here, so the esbuild.config.js the Dockerfile runs is the exact thing under
 * test, including its own hygiene assertions.
 */

declare function require(id: string): unknown;
declare const __dirname: string;

interface FileSystem {
  existsSync: (file: string) => boolean;
  readFileSync: (file: string, encoding: string) => string;
}

interface PathModule {
  join: (...parts: Array<string>) => string;
}

interface ChildProcess {
  execFileSync: (
    file: string,
    args: Array<string>,
    options: {
      cwd: string;
      env: Record<string, string | undefined>;
      encoding?: string;
    },
  ) => unknown;
}

interface ProcessLike {
  env: Record<string, string | undefined>;
  execPath: string;
}

interface HashLike {
  update: (value: string) => HashLike;
  digest: (encoding: string) => string;
}

interface CryptoLike {
  createHash: (algorithm: string) => HashLike;
}

interface VmLike {
  runInNewContext: (
    source: string,
    context: Record<string, unknown>,
  ) => unknown;
}

declare const process: ProcessLike;

const fs: FileSystem = require("fs") as FileSystem;
const nodePath: PathModule = require("path") as PathModule;
const childProcess: ChildProcess = require("child_process") as ChildProcess;
const crypto: CryptoLike = require("crypto") as CryptoLike;
const nodeVm: VmLike = require("vm") as VmLike;

const PACKAGE_ROOT: string = nodePath.join(__dirname, "..");
const DIST: string = nodePath.join(PACKAGE_ROOT, "public", "dist");
const packageJson: { version: string } = require(
  nodePath.join(PACKAGE_ROOT, "package.json"),
) as { version: string };

describe("bundle hygiene", (): void => {
  let recorderBundle: string = "";
  let loaderBundle: string = "";
  let manifest: {
    recorderVersion: string;
    rrwebVersion: string;
    files: Record<
      string,
      { bytes: number; gzipBytes: number; integrity: string }
    >;
  };

  beforeAll((): void => {
    childProcess.execFileSync(
      process.execPath,
      [nodePath.join(PACKAGE_ROOT, "esbuild.config.js")],
      {
        cwd: PACKAGE_ROOT,
        env: { ...process.env, NODE_ENV: "production" },
      },
    );

    recorderBundle = fs.readFileSync(
      nodePath.join(DIST, "recorder.js"),
      "utf8",
    );
    loaderBundle = fs.readFileSync(nodePath.join(DIST, "loader.js"), "utf8");
    manifest = JSON.parse(
      fs.readFileSync(nodePath.join(DIST, "manifest.json"), "utf8"),
    ) as typeof manifest;
  }, 120000);

  it("emits both artifacts and a manifest", (): void => {
    expect(fs.existsSync(nodePath.join(DIST, "recorder.js"))).toBe(true);
    expect(fs.existsSync(nodePath.join(DIST, "loader.js"))).toBe(true);
    expect(manifest.rrwebVersion).toBe("2.1.1");
    expect(manifest.files["recorder.js"]?.integrity).toMatch(/^sha384-/);
  });

  it("publishes latest with SRI for the exact recorder bytes", (): void => {
    const sha384Base64: string = crypto
      .createHash("sha384")
      .update(recorderBundle)
      .digest("base64");

    expect(manifest.recorderVersion).toBe("latest");
    expect(manifest.files["recorder.js"]?.integrity).toBe(
      `sha384-${sha384Base64}`,
    );
  });

  it("keeps the runtime recorder version separate from the artifact locator", (): void => {
    const context: Record<string, unknown> = {};

    nodeVm.runInNewContext(recorderBundle, context);

    const api: {
      getDiagnostics: () => { version: string };
      version: string;
    } = context["OneUptimeReplay"] as {
      getDiagnostics: () => { version: string };
      version: string;
    };

    expect(api.version).toBe(packageJson.version);
    expect(api.getDiagnostics().version).toBe(packageJson.version);
    expect(api.version).not.toBe(manifest.recorderVersion);
    expect(api.version.length).toBeLessThanOrEqual(32);
  });

  /*
   * Gzip is what the customer's browser downloads, and it was previously
   * unbudgeted: only the raw size was checked, and minified JavaScript
   * compresses at wildly different ratios depending on what changed.
   */
  it("records the gzip size of both artifacts", (): void => {
    const recorderGzip: number = manifest.files["recorder.js"]?.gzipBytes || 0;
    const loaderGzip: number = manifest.files["loader.js"]?.gzipBytes || 0;

    expect(recorderGzip).toBeGreaterThan(0);
    /*
     * 90 KB since the session-replay overhaul (web vitals, the retrying
     * transport, cross-tab adoption, attribute masking, the public API and
     * click/custom/visibility events), 92 KB since offline mode, 93 KB
     * since automatic same-origin trace propagation (2026-09-24, issue
     * #3979: 94178 gzip after, 92376 before the feature), 95 KB since INP
     * per single-page-app view (2026-09-26, issue #3975: 95550 gzip after,
     * 94102 before), 97 KB since the idle pause (2026-10-02, issue #4208:
     * 97650 gzip after, 96723 before), 100 KB since frustration signals an
     * application defines itself (2026-11-09, issue #6443: 101329 gzip
     * after, 99229 before), 103 KB since product analytics events
     * (2026-11-10, issue #6444: 104156 gzip after, 101329 before), 105 KB
     * since Retry-After is read as RFC 9110 writes it (2026-11-16, issue
     * #8928: 106276 gzip after, 105353 before), and held there through the
     * replay policy's page rules and readable event properties (2026-11-19,
     * issues #7502, #7501, #8019: 106688 gzip after, 106391 before), 107 KB
     * since a selector the browser cannot read hides all it could mean
     * (2026-12-25, issue #17862: 107655 gzip after, 107434 before), 109 KB
     * since what a masking mode promises holds everywhere on the page
     * (2027-01-02: 109360 gzip after, 107963 before);
     * esbuild.config.js carries the measurements and the itemised reasons.
     * Asserted here as well as there on purpose - see the loader note below.
     */
    expect(recorderGzip).toBeLessThanOrEqual(109 * 1024);
    expect(loaderGzip).toBeGreaterThan(0);

    /*
     * Raised from 3 KB for src/Debug.ts and the decision points that report
     * through it. esbuild.config.js carries the measurement and the reason;
     * the two numbers are asserted in both places on purpose, because a
     * budget only enforced by the thing being budgeted is not a budget.
     */
    /*
     * Raised to 6.5 KB gzip on 2026-11-29 (issue #11752) for Always-mode
     * pre-sampling in the loader (skipping the ~105 KB recorder.js download
     * entirely for unsampled visitors) and content-hashed immutable URLs.
     */
    expect(loaderGzip).toBeLessThanOrEqual(6.5 * 1024);
  });

  it("stamps the mutable artifact label the loader will request", (): void => {
    expect(manifest.recorderVersion).toBe("latest");
  });

  /*
   * The reason the shared pure logic is COPIED in at build time rather than
   * imported: Common/UI/Config.ts reads window.process.env, which only exists
   * because the OneUptime Dashboard server injects /env.js, and
   * Common/package.json pulls express, typeorm and stripe.
   */
  it("carries no server dependency and no process.env", (): void => {
    for (const bundle of [recorderBundle, loaderBundle]) {
      expect(bundle).not.toContain("process.env");
      expect(bundle).not.toMatch(/\bexpress\b/);
      expect(bundle).not.toMatch(/\btypeorm\b/);
      expect(bundle).not.toMatch(/\bstripe\b/i);
      expect(bundle).not.toContain("node_modules");
    }
  });

  /*
   * A customer's page may be read behind a security gateway that cuts
   * private keys out of what passes through it, and takes these words, with
   * the code beside them, for one (#21995). The frontends' builds escape
   * them (Common/UI/esbuild-private-key-text.js); this build is its own.
   */
  it("spells no private key a security gateway would cut out of it", (): void => {
    for (const bundle of [recorderBundle, loaderBundle]) {
      expect(bundle).not.toContain("PRIVATE KEY");
    }
  });

  /*
   * IIFE with one global, because it is loaded by a plain <script src> from
   * arbitrary customer pages. ESM would need type="module" and splitting
   * would need chunk URLs the page cannot know in advance.
   */
  it("publishes the recorder as an IIFE under one global", (): void => {
    expect(recorderBundle).toContain("var OneUptimeReplay");
    expect(recorderBundle).not.toContain("export {");
    expect(recorderBundle).not.toContain("import(");
  });

  it("inlines the shared Rum logic instead of importing Common", (): void => {
    expect(recorderBundle).not.toContain('require("Common');
    expect(recorderBundle).not.toContain('from"Common');

    /*
     * A token that exists ONLY in Common/Utils/Rum/Masking proves the shared
     * module really was inlined rather than stubbed out. esbuild escapes
     * non-ASCII by default, so the mask character is matched in its escaped
     * form.
     */
    expect(recorderBundle).toContain("cc-exp-month");
    expect(recorderBundle).toMatch(/\\u2022|•/);
  });

  it("keeps rrweb out of the loader stub", (): void => {
    /* A distinctive rrweb internal that would appear if it were bundled. */
    expect(loaderBundle).not.toContain("rrweb");
    expect(loaderBundle).not.toContain("takeFullSnapshot");
    /*
     * Raised from 16.5 KB to 17.5 KB on 2027-01-02: consent can be withdrawn
     * on a page the loader leaves without a recorder as well.
     */
    expect(loaderBundle.length).toBeLessThan(17.5 * 1024);
  });

  it("contains the recorder itself", (): void => {
    expect(recorderBundle).toContain("takeFullSnapshot");
    expect(recorderBundle.length).toBeGreaterThan(100 * 1024);
    /*
     * 323 KB since web vitals were timed as the web-vitals library times
     * them (2026-10-22, issue #5181: 329727 bytes after, 325428 before),
     * 325 KB since a prerendered page is recorded only once it is opened
     * (2026-10-26: 331411 bytes after, 329727 before), 333 KB since
     * frustration signals an application defines itself (2026-11-09, issue
     * #6443: 339513 bytes after, 331424 before), 342 KB since product
     * analytics events (2026-11-10, issue #6444: 348775 bytes after, 339513
     * before), 344 KB since a page that records only some of its parts
     * (2026-11-12, issue #6834: 351173 bytes after, 348775 before), 346 KB
     * since the scrubber keeps a mobile app's address, redacts a JSON Web
     * Token and a twice-escaped address, and a page pattern reads "/café"
     * (2026-11-15, issues #8384, #8385, #8195: 352794 bytes after, 352562
     * before), 348 KB since Retry-After is read as RFC 9110 writes it
     * (2026-11-16, issue #8928: 354855 bytes after, 352802 before), and
     * held there through the replay policy's page rules and readable event
     * properties, which the code the recorder no longer carries paid for
     * (2026-11-19, issues #7502, #7501, #8019: 356274 bytes after, 355297
     * before); esbuild.config.js carries the measurements and the reasons.
     */
    /*
     * Raised from 348 KB to 352 KB raw on 2026-11-29 (issue #11752; gzip
     * budget unchanged at 105 KB): multi-frame batching (up to 8 chunks/POST),
     * 25s AbortController upload timeout, retry/throttle jitter, and pausing
     * ProductAnalytics route polling while hidden.
     */
    /*
     * Raised from 352 KB to 357 KB raw on 2027-01-02 for what each masking
     * mode promises, held everywhere on the page.
     */
    expect(recorderBundle.length).toBeLessThan(357 * 1024);
  });

  /*
   * The customer's page loads the stub, and only then the latest artifact.
   * That two-stage load keeps privacy policy ahead of recorder startup.
   */
  it("has the loader fetch config before loading anything", (): void => {
    expect(loaderBundle).toContain("/session-replay/v1/config");
    expect(loaderBundle).toContain("globalPrivacyControl");
    expect(loaderBundle).toContain("integrity");
  });

  /*
   * The diagnostics have to survive into BOTH artifacts, and the loader's
   * copy is the one that matters most: the stub decides five different ways
   * not to record, all of them before the recorder artifact exists.
   */
  it("ships the diagnostics switch in both bundles", (): void => {
    for (const bundle of [recorderBundle, loaderBundle]) {
      expect(bundle).toContain("oneuptime.sessionReplay.debug");
      expect(bundle).toContain("oneuptime_debug");
      expect(bundle).toContain("__ONEUPTIME_SESSION_REPLAY_DEBUG__");
    }
  });

  it("exposes getDiagnostics on the artifact's public API", (): void => {
    expect(recorderBundle).toContain("getDiagnostics");
    expect(recorderBundle).toContain("setDebug");
    expect(recorderBundle).toContain("getVisitorId");
  });

  /*
   * The README tells a customer which localStorage key the anonymous visitor
   * id lives under, so they can clear it from their own consent flow. The
   * built artifact is the thing that has to agree with that sentence.
   */
  it("stores the visitor id under the documented localStorage key", (): void => {
    expect(recorderBundle).toContain("oneuptime.replay.visitor");
    expect(loaderBundle).not.toContain("oneuptime.replay.visitor");
  });

  /*
   * The output is off unless somebody asks for it. A recorder that printed
   * on every visitor of every customer would be noise on somebody else's
   * site, so the console calls must be reached through the enabled check
   * rather than sprinkled across the bundle.
   */
  it("routes every console call in the loader through the diagnostics switch", (): void => {
    const consoleCalls: number = (
      loaderBundle.match(/console\.(info|warn|log|error|debug)/g) || []
    ).length;

    /*
     * Exactly one: the unconditional misconfiguration warning, which is a
     * setup error on the customer's own page and is meant to be seen. The
     * diagnostics writer reaches the console through a dynamic property
     * lookup on globalThis.console (a page may have replaced or frozen it),
     * so it contributes no literal `console.` at all - which makes this a
     * sharp check that no bare console call was added outside the switch.
     */
    expect(consoleCalls).toBe(1);
  });
});

/*
 * The Common allow-list, exercised directly.
 *
 * The plugin used to hook only `^Common/` specifiers, which are what this
 * package's own src/ writes. Files INSIDE Common reach each other with
 * relative paths - Common/Utils/Rum/ChunkMath.ts imports
 * "../../Types/Rum/SessionReplay" - and those resolved natively and
 * unchecked, so a future "../../Types/Dictionary" added inside a Rum module
 * would have been inlined silently into a bundle served to third-party
 * origins. The FORBIDDEN_IN_BUNDLE grep is a backstop, not a substitute: a
 * Common module with no express/typeorm/process.env token passes it.
 *
 * Driven through a child Node process because esbuild's own startup invariant
 * check fails under jsdom, and requiring esbuild.config.js loads esbuild.
 */
describe("common allow-list resolver", (): void => {
  interface ResolverCase {
    name: string;
    blocked: boolean;
  }

  let results: Record<string, boolean> = {};

  beforeAll((): void => {
    const script: string = [
      `const config = require(${JSON.stringify(nodePath.join(PACKAGE_ROOT, "esbuild.config.js"))});`,
      `const p = require("path");`,
      `const rum = p.join(config.COMMON_ROOT, "Utils", "Rum");`,
      `const typesRum = p.join(config.COMMON_ROOT, "Types", "Rum");`,
      `const src = p.join(${JSON.stringify(PACKAGE_ROOT)}, "src");`,
      `const cases = [`,
      `  ["relative-escape-from-common", { path: "../../Types/Dictionary", resolveDir: rum, importer: p.join(rum, "ChunkMath.ts") }],`,
      `  ["relative-deep-escape", { path: "../../Server/Utils/Express", resolveDir: rum, importer: p.join(rum, "ChunkMath.ts") }],`,
      `  ["relative-allowed-cross-rum", { path: "../../Types/Rum/SessionReplay", resolveDir: rum, importer: p.join(rum, "ChunkMath.ts") }],`,
      `  ["relative-allowed-sibling", { path: "./SessionReplayConsentMode", resolveDir: typesRum, importer: p.join(typesRum, "SessionReplay.ts") }],`,
      `  ["package-from-common", { path: "typeorm", resolveDir: rum, importer: p.join(rum, "ChunkMath.ts") }],`,
      `  ["package-from-src", { path: "rrweb", resolveDir: src, importer: p.join(src, "Recorder.ts") }],`,
      `  ["relative-inside-src", { path: "./Chunker", resolveDir: src, importer: p.join(src, "Recorder.ts") }],`,
      `  ["relative-allowed-retry-after", { path: "../RetryAfter", resolveDir: rum, importer: p.join(rum, "ChunkMath.ts") }],`,
      `  ["relative-escape-beside-retry-after", { path: "../API", resolveDir: rum, importer: p.join(rum, "ChunkMath.ts") }],`,
      `  ["package-from-retry-after", { path: "axios", resolveDir: p.join(config.COMMON_ROOT, "Utils"), importer: p.join(config.COMMON_ROOT, "Utils", "RetryAfter.ts") }],`,
      `];`,
      `const out = {};`,
      `for (const [name, args] of cases) { out[name] = Boolean(config.resolveCommonEscape(args)); }`,
      `process.stdout.write(JSON.stringify(out));`,
    ].join("\n");

    const raw: unknown = childProcess.execFileSync(
      process.execPath,
      ["-e", script],
      {
        cwd: PACKAGE_ROOT,
        env: { ...process.env },
        encoding: "utf8",
      },
    );

    results = JSON.parse(String(raw)) as Record<string, boolean>;
  }, 60000);

  const expected: Array<ResolverCase> = [
    { name: "relative-escape-from-common", blocked: true },
    { name: "relative-deep-escape", blocked: true },
    { name: "relative-allowed-cross-rum", blocked: false },
    { name: "relative-allowed-sibling", blocked: false },
    { name: "package-from-common", blocked: true },
    { name: "package-from-src", blocked: false },
    { name: "relative-inside-src", blocked: false },
    // The one file outside Rum that may be inlined, and nothing beside it.
    { name: "relative-allowed-retry-after", blocked: false },
    { name: "relative-escape-beside-retry-after", blocked: true },
    { name: "package-from-retry-after", blocked: true },
  ];

  /*
   * it.each rather than a for loop: `results` is populated in beforeAll, so a
   * closure declared inside a loop closes over a binding that is still empty
   * at declaration time, which is exactly what no-loop-func warns about.
   */
  it.each(expected)(
    "$name is resolved as expected",
    (testCase: ResolverCase): void => {
      expect(results[testCase.name]).toBe(testCase.blocked);
    },
  );
});

/* Marks this file as a module, so its ambient Node declarations stay local. */
export {};
