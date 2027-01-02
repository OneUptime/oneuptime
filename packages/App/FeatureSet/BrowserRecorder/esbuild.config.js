/**
 * esbuild configuration for the OneUptime session-replay browser recorder.
 *
 * This deliberately does NOT call createConfig() from
 * Common/UI/esbuild-config.js. That factory hardcodes format: "esm",
 * splitting: true and a React/i18next/mermaid/CSS plugin chain — an
 * ESM + code-split bundle cannot be loaded by a plain <script src> on a
 * customer's site, and none of those plugins have anything to do with a
 * recorder that must stay ~50 KB gzip.
 *
 * Two artifacts come out of here:
 *
 *   loader.js    served at /telemetry/session-replay/v1/recorder.js with a
 *                short max-age. Fetches config, honours enabled/consent/
 *                DNT/GPC, then loads the latest artifact. Kept tiny and
 *                rrweb-free so a bad recorder release is recoverable by
 *                replacing one mutable artifact.
 *
 *   recorder.js  served at /telemetry/session-replay/latest/recorder.js with
 *                Cache-Control: no-store and SRI. Contains rrweb.
 */

const esbuild = require("esbuild");
const path = require("path");
const fs = require("fs");
const crypto = require("crypto");
const zlib = require("zlib");

const packageJson = require("./package.json");

/*
 * The short build version stamped into diagnostics and upload envelopes; the
 * public artifact itself is deliberately addressed as `latest` and does not
 * expose this version in its URL.
 */
const RECORDER_VERSION_PATTERN = /^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$/;
const LATEST_RECORDER_VERSION = "latest";

const OUT_DIR = path.resolve(__dirname, "./public/dist");

const COMMON_ROOT = path.resolve(__dirname, "../../../Common");

/*
 * The ONLY Common paths this bundle may reach. Everything else in Common
 * transitively drags in express / typeorm / stripe, or reads
 * window.process.env (Common/UI/Config.ts) which only exists inside the
 * OneUptime Dashboard. The modules below are deliberately dependency-free
 * so they can be inlined here and unit-tested once for both sides of the
 * wire.
 */
const ALLOWED_COMMON_PREFIXES = ["Common/Utils/Rum/", "Common/Types/Rum/"];

/*
 * Single files outside those directories that the bundle may inline too,
 * each one importing nothing (the escape check below still holds them to
 * it). Common/Utils/RetryAfter reads a throttled answer's Retry-After as RFC
 * 9110 writes it: the one reader every OneUptime client shares (issue
 * #8928), so the recorder waits as the server asked, never at once.
 */
const ALLOWED_COMMON_FILES = ["Common/Utils/RetryAfter"];

/*
 * The same allow-list expressed as absolute directories, for the RELATIVE
 * import check below. Files inside Common reach each other with relative
 * specifiers ("../../Types/Rum/SessionReplay"), which never match the
 * ^Common/ filter and so resolved natively and unchecked - meaning a future
 * `import Dictionary from "../../Types/Dictionary"` added inside a Rum module
 * would have been inlined silently into a bundle served to third-party
 * origins.
 */
const ALLOWED_COMMON_DIRECTORIES = [
  path.join(COMMON_ROOT, "Utils", "Rum"),
  path.join(COMMON_ROOT, "Types", "Rum"),
];

/*
 * ALLOWED_COMMON_FILES as absolute paths with no extension, for the same
 * check: a relative specifier names a file without its ".ts".
 */
const ALLOWED_COMMON_FILE_PATHS = ALLOWED_COMMON_FILES.map((file) => {
  return path.join(COMMON_ROOT, file.replace(/^Common\//, ""));
});

// What may be inlined, said in an error.
const ALLOWED_COMMON_DESCRIPTION = [
  ...ALLOWED_COMMON_PREFIXES,
  ...ALLOWED_COMMON_FILES,
].join(", ");

/*
 * Substrings that must never appear in a shipped artifact. Checked with
 * word boundaries so "expression" does not trip the "express" rule.
 */
const FORBIDDEN_IN_BUNDLE = [
  /process\.env/,
  /\bexpress\b/,
  /\btypeorm\b/,
  /\bstripe\b/i,
];

/*
 * Size budgets. Not vanity numbers: the loader is on the critical path of
 * every page view on a customer's site, and the artifact is a RUM vendor's
 * own contribution to its customer's Core Web Vitals.
 */
/*
 * Raised from 6 KB after three deliberate feature sets landed in the stub:
 * the pre-load early-error buffer, the host-defaulting + misconfiguration
 * warning from the end-to-end fixes, and the /telemetry-prefixed paths.
 * Measured 6345 bytes at the time of that raise.
 *
 * Raised again from 7 KB for the diagnostics module (src/Debug.ts) and the
 * ~20 decision points that report through it. Measured 12386 bytes raw /
 * 4662 gzip at the time of this raise, against 6608 / 2596 before it.
 *
 * That is a real cost - the stub is on the critical path of every page view
 * on a customer's site - and it was taken deliberately. The stub's entire
 * job is to decide NOT to record: no init options, a privacy signal, a
 * config fetch that 404s behind a reverse proxy, an application that is
 * switched off, a deployment whose recorder artifact was never built. All
 * five produced exactly the same observable outcome (nothing at all, not
 * even a network request) and there was no way to tell them apart from the
 * failing browser, which is where the answer has to be found: server
 * telemetry cannot see a recorder that never loaded. Roughly 1.9 KB gzip,
 * once, to make those five distinguishable is the better trade than the
 * support round trips the silence costs - and the output is off unless
 * somebody asks for it.
 *
 * Raised again from 13 KB to 13.5 KB for offline mode, whose one loader-side
 * cost is reading the data-oneuptime-offline-storage opt-out: the stub
 * normalises the init options before it hands them to the artifact, so an
 * option it does not read never reaches the recorder. Measured 13322 bytes
 * raw / 4930 gzip after, against 13181 / 4890 before; the gzip budget below
 * is unchanged.
 *
 * The recorder's raw budget was raised from 320 KB to 323 KB on 2026-10-22
 * for web vitals timed as the web-vitals library times them (issue #5181,
 * src/PerformanceRecorder.ts): a page the browser prerendered is measured
 * from when the visitor opened it (FCP 68 ms had read 2.1 s), a page hidden
 * before it painted reports no FCP, LCP or CLS, a page restored from the
 * back/forward cache reports vitals of its own, CLS is reported again when
 * it grew after the visitor came back, only the visitor's input settles
 * LCP, and first-input gives a page of quick interactions its INP.
 * Measured after: recorder.js 329727 bytes raw / 98655 gzip; before it
 * 325428 / 97660. The gzip budget below still holds it and is unchanged;
 * the raw one is the measured size plus about 1 KB, rounded up to a whole
 * KB, the rule the gzip raises below follow.
 *
 * Raised again from 323 KB to 325 KB on 2026-10-26 for a prerendered page
 * recorded only once it is opened (src/Index.ts): Chrome prerenders a page
 * it expects to be opened, and speculation rules name more, and a prerender
 * nobody opened uploaded a session nobody visited. The recorder is now built
 * at prerenderingchange; until then the page's API calls are queued and the
 * errors it throws are kept by the pre-load error buffer, which the artifact
 * did not carry before. Measured after: recorder.js 331411 bytes raw / 99218
 * gzip; before it 329727 / 98655. The gzip budget still holds it (110 bytes
 * to spare) and is unchanged; the raw one follows the same rule.
 *
 * Raised again from 325 KB to 333 KB on 2026-11-09 for frustration signals
 * an application defines itself (issue #6443, src/CustomSignalDetector.ts
 * and Common's SessionReplayFrustrationSignals): the built-in rules read
 * their numbers, switches and ignored elements from the replay config
 * instead of constants, and the recorder detects the application's own
 * signals - a click on an element, a page, a track() event, an error's
 * text - marks them in the stream and counts them on the envelope. The
 * shared module carries the config's defensive reader (every number pulled
 * into its range, every signal checked) and the linear page matcher.
 * Measured after: recorder.js 339513 bytes raw / 101329 gzip; before it
 * 331424 / 99229. The loader is unchanged at 13333 / 4912. Both budgets
 * follow the rule: the measured size plus about 1 KB, rounded up to a
 * whole KB.
 *
 * Raised again from 333 KB to 342 KB on 2026-11-10 for product analytics
 * events (issue #6444, src/ProductAnalytics.ts and Common's
 * ProductAnalyticsEvents): with product analytics on, every session the
 * replay policy lets the recorder run in - the ones the replay sample
 * leaves out too - sends its start, its page views (single-page-app routes
 * and hash routes included), its track() events and the new metric()
 * points as small JSON batches beside the recording, holding them for
 * consent and sending a failed batch again under the same id. The reads
 * behind the Events, Funnels and Retention pages live in a module of their
 * own (ProductAnalyticsEventReads) so none of them is carried here.
 * Measured after: recorder.js 348775 bytes raw / 104156 gzip; before it
 * 339513 / 101329. The loader is unchanged at 13333 / 4912. Both budgets
 * follow the rule.
 *
 * Raised again from 342 KB to 344 KB on 2026-11-12 for a page that records
 * only some of its parts (issue #6834, OneUptime's own Dashboard): pause()
 * and resume() held by the page on the idle-pause machinery, the init
 * global's maskAllText and blockSelectors (src/PageMasking.ts, which only
 * ever add masking), and the oneuptime-unmask class that lets a page's own
 * interface words through MaskAllText. Measured after: recorder.js 351173
 * bytes raw / 104678 gzip; before it 348775 / 104156. The gzip budget still
 * holds it and is unchanged. The loader does not carry any of it and is
 * unchanged at 13333 bytes raw. Same rule.
 *
 * Raised again from 344 KB to 346 KB on 2026-11-15 for what Common's
 * UrlScrubber and page matcher read now (issues #8384, #8385, #8195): a
 * scheme with no origin keeps its scheme and host instead of "null", a
 * JSON Web Token and an address escaped twice in a path are redacted, and a
 * page pattern is compared in the spelling a person reads ("/café"). The
 * build was already over the budget before them: 352562 bytes raw / 105250
 * gzip, 306 bytes past it, after the recorder named its pages with
 * ProductAnalyticsEvents' scrubbing rule (#8197). Measured after:
 * recorder.js 352794 bytes raw / 105343 gzip. The gzip budget still holds
 * it and is unchanged; the loader carries none of it. Same rule.
 *
 * Raised again from 346 KB to 348 KB on 2026-11-16 for a throttled answer's
 * Retry-After read as RFC 9110 writes it (issue #8928): the transport and
 * product analytics read it with Common's RetryAfter, the one reader every
 * OneUptime client shares (src/Transport.ts, src/ProductAnalytics.ts).
 * parseInt read "1.5" as a second and "5 seconds" as five, and Date.parse
 * took "-5" for a day in 2001; now anything but whole seconds or one of the
 * three HTTP-date shapes is no Retry-After, and asctime is read in UTC.
 * Measured after: recorder.js 354855 bytes raw / 106276 gzip; before it
 * 352802 / 105353, which had left 119 bytes of gzip headroom. The loader
 * carries none of it and is unchanged at 13333 bytes raw. Same rule.
 *
 * Raised from 13.5 KB / 5 KB gzip to 16.5 KB / 6.5 KB gzip for loader.js and
 * from 348 KB to 352 KB raw for recorder.js (gzip unchanged at 105 KB) on
 * 2026-11-29 (issue #11752): loader.js now evaluates deterministic Always
 * sampling before downloading recorder.js (saving ~105 KB gzip on every
 * unsampled visitor page load) and requests content-hashed immutable
 * `recorder.<hash>.js` URLs (eliminating repeated 105 KB downloads across
 * navigations); recorder.js adds multi-frame batching (up to 8 chunks/POST),
 * a 25s AbortController timeout on uploads, retry/throttle jitter, and
 * pauses ProductAnalytics route polling while hidden. Measured after:
 * recorder.js 358691 bytes raw / 107444 gzip; loader.js 15514 raw / 5750 gzip.
 *
 * Raised from 352 KB to 357 KB for recorder.js on 2027-01-02 for what each
 * masking mode promises, held wherever on the page something is entered or
 * is asked to be masked, and whichever way it gets into the recording
 * (src/Masking.ts: shadow roots and frames, attributes, editors, ticked
 * answers, lists, emptied fields, an error's stack). Measured after all of
 * it: recorder.js 363675 bytes raw / 109360 gzip; before it 360114 /
 * 107963, which had left 334 bytes of headroom. The loader carries none of
 * it. Same rule.
 *
 * Raised from 16.5 KB to 17.5 KB for loader.js on 2027-01-02: consent can be
 * withdrawn on a page the loader leaves without a recorder as well
 * (src/Withdrawal.ts). Measured after: loader.js 17024 bytes raw /
 * 6324 gzip; before it 16106 / 5954. recorder.js, 364413 / 109644
 * with its part of it, stays within the raise above.
 */
const LOADER_MAX_BYTES = 17.5 * 1024;
const RECORDER_MAX_BYTES = 357 * 1024;

/*
 * Gzip budgets, which are the numbers a customer's browser actually pays.
 * The raw budgets above were the only guard, and raw size is a poor proxy:
 * minified JavaScript compresses 3-4x, and by very different ratios
 * depending on what changed.
 *
 * Measured after the diagnostics module landed: recorder.js 245 KB raw /
 * 75.7 KB gzip, loader.js 12.1 KB raw / 4.6 KB gzip. Before it, and for the
 * measurements the rest of this note is based on: recorder.js 227 KB raw /
 * 70.7 KB gzip, loader.js 4.7 KB raw / 1.9 KB gzip. Of the recorder's 70.7 KB, rrweb's
 * record entry point alone is 57.8 KB gzip (182 KB raw) with the Replayer,
 * xstate, the fflate packer and the canvas-webgl path all already tree-shaken
 * out; this package's own 15 modules are the remaining ~12.8 KB. The design
 * doc's ~52 KB estimate is therefore below rrweb's own floor and cannot be
 * met without forking rrweb - see README.md, "Bundle weight".
 *
 * The budgets are set just above the measured values so a regression fails
 * the build rather than being discovered in a customer's Core Web Vitals.
 *
 * Raised from 78 KB for the session-replay overhaul (September 2026). What
 * the extra ~12 KB gzip buys, all of it customer-visible: web vitals
 * (LCP/FCP/CLS/INP/TTFB) on every page; a transport that retries with
 * backoff, honours throttle directives and splits the terminal flush so a
 * tab switch no longer drops the last chunk; cross-tab session adoption;
 * attribute masking under MaskAllText and hidden-input masking; the public
 * API (identify with traits, track, setTags/addTag, onSessionChange,
 * diagnostics decisions); labelled click, visibility and custom events.
 * Measured after: recorder.js 288.9 KB raw / 87.5 KB gzip; before the
 * overhaul 245 KB / 75.7 KB. rrweb's record entry point is still the
 * fixed 57.8 KB floor of that number.
 *
 * Raised from 90 KB to 92 KB for offline mode (src/OfflineStore.ts and the
 * transport's offline half): a recording that survives the visitor losing
 * their connection - no circuit-breaker strike for an outage, a queue
 * bounded by size instead of eight chunks, an IndexedDB copy so a tab
 * closed while offline hands its recording to the next page, and a
 * cross-tab claim so that copy is uploaded exactly once. Measured after:
 * recorder.js 306.3 KB raw / 90.1 KB gzip (92296 bytes); before it
 * 298.5 KB / 87.9 KB (90018 bytes).
 *
 * Raised from 92 KB to 93 KB on 2026-09-24 for automatic same-origin trace
 * propagation (issue #3979, src/NetworkRecorder.ts): the page's own
 * requests carry a traceparent and a tracestate naming the session, so
 * backend telemetry links to the recording with no customer code - plus
 * the redirect breaker that turns it off when a redirect target refuses
 * the headers, the read-back of a traceparent a tracer inside our wrapper
 * set, and the per-agent checks that leave the traceparent to Datadog, New
 * Relic or Elastic only while that agent will really add one. Measured
 * after: recorder.js 311368 bytes raw / 94178 gzip; before the feature
 * 306282 / 92376. The loader is unchanged at 13322 / 4907. The new budget
 * is the measured size plus about 1 KB, rounded up to a whole KB.
 *
 * Raised from 93 KB to 95 KB on 2026-09-26 for INP per single-page-app
 * view (issue #3975, src/PerformanceRecorder.ts): every route change now
 * closes a view and reports that view's INP - with the p98 outlier skip,
 * the settle period that charges the navigating click to the page it was
 * clicked on, and the attribution (interaction type, a structural target
 * selector that survives the router removing the element, and the input
 * delay / processing / presentation split). Measured after: recorder.js
 * 316719 bytes raw / 95550 gzip; before the feature 311368 / 94102. The
 * loader is unchanged at 13322 / 4930. Same rule as above: the measured
 * size plus about 1 KB, rounded up to a whole KB.
 *
 * Raised from 95 KB to 97 KB on 2026-10-02 for the idle pause (issue
 * #4208, src/Recorder.ts): after five minutes without input the recorder
 * reports the page's vitals, marks the pause, stops rrweb and records
 * nothing - no DOM, no requests, no console, no caps spent, no session id
 * on the page's requests - until the next input resumes the same session on
 * a fresh snapshot, with every seal sent while paused dated at the footage;
 * plus the direct keydown / wheel / pointer / touch listeners that decide
 * what counts as someone being there. An unattended tab stops costing the
 * customer upload and storage, and its page the work of observing it.
 * Measured after: recorder.js 325412 bytes raw / 97650 gzip; before the
 * feature 321643 / 96723 (master with the #4206 identity work, which had
 * left 557 bytes of headroom). The loader is 13333 / 4912, against
 * 13322 / 4907 before. Same rule: the measured size plus about 1 KB,
 * rounded up to a whole KB.
 *
 * Raised from 97 KB to 100 KB on 2026-11-09 for frustration signals an
 * application defines itself (issue #6443; the raw budget's note above
 * says what they are). Measured after: recorder.js 101329 gzip; before it
 * 99229, which had left 99 bytes of headroom. Same rule.
 *
 * Raised from 100 KB to 103 KB on 2026-11-10 for product analytics events
 * (issue #6444; the raw budget's note above says what they are). Measured
 * after: recorder.js 104156 gzip; before it 101329. Same rule.
 *
 * Raised from 103 KB to 105 KB on 2026-11-16 for Retry-After read as RFC
 * 9110 writes it (issue #8928; the raw budget's note above says what it
 * is). Measured after: recorder.js 106276 gzip; before it 105353, which had
 * left 119 bytes of headroom. Same rule.
 *
 * Held at 105 KB on 2026-11-19 for page rules and readable event
 * properties (issues #7502, #7501, #8019; the raw budget's note above says
 * what they are). Measured after: recorder.js 106688 gzip, 832 bytes under
 * it; before it 106391.
 *
 * Raised from 105 KB to 107 KB on 2026-12-25 for selectors that a browser
 * cannot read (issue #17862, src/PageMasking.ts): one of them leaves the
 * rest of its list working, and all it could have meant is hidden, so a
 * typo no longer shows what it should hide. Measured after: recorder.js
 * 359291 bytes raw / 107655 gzip; before it 358653 / 107434, which had left
 * 86 bytes of headroom. The raw budget still holds it and the loader is
 * unchanged. Same rule.
 *
 * Raised from 107 KB to 109 KB on 2027-01-02 for what each masking mode
 * promises (the raw budget's note above says what it is). Measured after all
 * of it: recorder.js 109360 gzip; before it 107963. Same rule.
 * The loader's budget holds the withdrawal of consent, at 6324.
 */
const LOADER_MAX_GZIP_BYTES = 6.5 * 1024;
const RECORDER_MAX_GZIP_BYTES = 109 * 1024;

function isInside(directory, candidate) {
  const withSeparator = directory.endsWith(path.sep)
    ? directory
    : `${directory}${path.sep}`;

  return candidate === directory || candidate.startsWith(withSeparator);
}

function isAllowedCommonFile(absolutePath) {
  return (
    ALLOWED_COMMON_FILE_PATHS.includes(absolutePath.replace(/\.ts$/, "")) ||
    ALLOWED_COMMON_DIRECTORIES.some((directory) => {
      return isInside(directory, absolutePath);
    })
  );
}

/*
 * The catch-all resolver. Runs for EVERY specifier the first handler did not
 * claim, and only ever returns an error or nothing at all, so esbuild's own
 * resolution is unchanged for everything legitimate.
 *
 * Two escapes are closed here:
 *
 *   - a relative import from inside Common that lands outside the two Rum
 *     directories, and
 *   - a bare (package) specifier imported BY a Common module, since the
 *     inlined Rum modules are required to be dependency-free.
 *
 * The FORBIDDEN_IN_BUNDLE grep is a backstop for this, not a substitute: a
 * Common module carrying no express/typeorm/process.env token passes it.
 */
function resolveCommonEscape(args) {
  const importer = args.importer || "";
  const importerIsCommon = isInside(COMMON_ROOT, importer);
  const isRelative = args.path.startsWith(".");

  if (!isRelative) {
    if (!importerIsCommon || args.path.startsWith("Common/")) {
      return undefined;
    }

    return {
      errors: [
        {
          text:
            `${path.relative(COMMON_ROOT, importer)} imports the package ` +
            `"${args.path}". Common modules inlined into the browser ` +
            `recorder must be dependency-free.`,
        },
      ],
    };
  }

  const resolved = path.resolve(args.resolveDir, args.path);

  if (!isInside(COMMON_ROOT, resolved)) {
    return undefined;
  }

  if (isAllowedCommonFile(resolved)) {
    return undefined;
  }

  return {
    errors: [
      {
        text:
          `The browser recorder may not reach ` +
          `"Common/${path.relative(COMMON_ROOT, resolved)}" (imported as ` +
          `"${args.path}" from ${importer || "an entry point"}). Only ` +
          `${ALLOWED_COMMON_DESCRIPTION} are inlined; everything ` +
          `else in Common pulls server dependencies or reads ` +
          `window.process.env.`,
      },
    ],
  };
}

function createCommonRumInlinePlugin() {
  return {
    name: "common-rum-inline",
    setup(build) {
      build.onResolve({ filter: /^Common\// }, (args) => {
        const isAllowed =
          ALLOWED_COMMON_FILES.includes(args.path) ||
          ALLOWED_COMMON_PREFIXES.some((prefix) => {
            return args.path.startsWith(prefix);
          });

        if (!isAllowed) {
          return {
            errors: [
              {
                text:
                  `The browser recorder may not import "${args.path}". ` +
                  `Only ${ALLOWED_COMMON_DESCRIPTION} are inlined; ` +
                  `everything else in Common pulls server dependencies or ` +
                  `reads window.process.env.`,
              },
            ],
          };
        }

        const relativePath = args.path.replace(/^Common\//, "");
        const resolved = path.join(COMMON_ROOT, `${relativePath}.ts`);

        if (!fs.existsSync(resolved)) {
          return {
            errors: [{ text: `Cannot resolve "${args.path}" to ${resolved}.` }],
          };
        }

        return { path: resolved };
      });

      build.onResolve({ filter: /.*/ }, resolveCommonEscape);
    },
  };
}

function createBaseConfig(isDev) {
  return {
    bundle: true,
    platform: "browser",

    /*
     * IIFE with a single global, because this is loaded by a plain
     * <script src> from arbitrary customer pages. ESM would require
     * type="module" (which customers cannot always add) and splitting
     * would require the page to fetch chunks we cannot name in advance.
     */
    format: "iife",
    splitting: false,

    /*
     * es2019 is the floor. Lower than the rest of the repo on purpose:
     * we do not get to pick the end user's browser.
     */
    target: "es2019",

    /*
     * Minified in every mode. The artifact ships to third parties in both
     * modes, and a dev build that is 4x the size hides bundle-weight
     * regressions until release day.
     */
    minify: true,
    sourcemap: isDev ? "inline" : false,
    treeShaking: true,
    legalComments: "none",

    /*
     * rrweb's published bundle carries the Replayer's xstate dependency,
     * which branches on process.env.NODE_ENV / process.env.LANG. We import
     * only { record }, so tree shaking normally drops it — these defines
     * make that guarantee unconditional rather than dependent on rrweb's
     * internal module graph staying side-effect-free.
     */
    define: {
      "process.env.NODE_ENV": '"production"',
      "process.env.LANG": '""',

      /*
       * Stamped onto every chunk envelope as recorderVersion, so a bad
       * masking release can be identified in ClickHouse after the fact.
       * This stays the product semver even though the public artifact locator
       * is `latest`; envelope version fields deliberately have a short length
       * limit and need a useful diagnostic value.
       *
       * Read through a typeof guard in src/Config.ts so unit tests, which
       * run without this define, still have a value.
       */
      __ONEUPTIME_RECORDER_VERSION__: JSON.stringify(packageJson.version),
    },

    plugins: [createCommonRumInlinePlugin()],
    loader: { ".ts": "ts" },
    resolveExtensions: [".ts", ".js", ".json"],
    metafile: true,
  };
}

function assertBundleHygiene(filePath, maxBytes, maxGzipBytes) {
  const contents = fs.readFileSync(filePath, "utf8");

  /*
   * A dev build carries an inline sourcemap, which is both far larger than the
   * code and a base64 copy of the original TypeScript - including the comments
   * that discuss express and process.env. Both checks below are about the
   * SHIPPED code, so the map is separated out first.
   *
   * Matched on the full data-URI annotation at the start of the final line:
   * rrweb's own CSS handling contains several "# sourceMappingURL=" string
   * literals, and truncating at the first of those would silently skip the
   * hygiene scan over most of the bundle.
   */
  const MAP_ANNOTATION = "\n//# sourceMappingURL=data:";
  const mapIndex = contents.lastIndexOf(MAP_ANNOTATION);
  const source = mapIndex === -1 ? contents : contents.slice(0, mapIndex);

  for (const forbidden of FORBIDDEN_IN_BUNDLE) {
    if (forbidden.test(source)) {
      throw new Error(
        `${path.basename(filePath)} contains forbidden pattern ${forbidden}. ` +
          `The recorder runs on customer pages and must not carry server code.`,
      );
    }
  }

  const bytes = Buffer.byteLength(source);

  if (bytes > maxBytes) {
    throw new Error(
      `${path.basename(filePath)} is ${bytes} bytes, over its ${maxBytes} byte budget.`,
    );
  }

  /*
   * Gzip is measured over the SHIPPED code, not the file: a dev build's
   * inline sourcemap would otherwise blow the budget for a reason no
   * customer ever pays for.
   */
  const gzipBytes = zlib.gzipSync(Buffer.from(source, "utf8"), {
    level: 9,
  }).length;

  if (gzipBytes > maxGzipBytes) {
    throw new Error(
      `${path.basename(filePath)} is ${gzipBytes} bytes gzipped, over its ` +
        `${maxGzipBytes} byte budget. Gzip is what the customer's browser ` +
        `downloads.`,
    );
  }

  /* The whole file is what a browser downloads; the budget is code only. */
  return {
    codeBytes: bytes,
    gzipBytes: gzipBytes,
    fileBytes: fs.statSync(filePath).size,
  };
}

function getSriHash(filePath) {
  const digest = crypto
    .createHash("sha384")
    .update(fs.readFileSync(filePath))
    .digest("base64");

  return `sha384-${digest}`;
}

async function buildAll() {
  const isDev = process.env.NODE_ENV !== "production";
  const isAnalyze = process.env.analyze === "true";
  const base = createBaseConfig(isDev);

  /*
   * Asserted before anything is emitted. This version is written to replay
   * diagnostics and upload envelopes, whose parser expects a short semver.
   */
  if (!RECORDER_VERSION_PATTERN.test(packageJson.version)) {
    throw new Error(
      `package.json version "${packageJson.version}" is not a semver the ` +
        `recorder can publish in diagnostics and upload envelopes. Expected ` +
        `${RECORDER_VERSION_PATTERN}.`,
    );
  }

  if (fs.existsSync(OUT_DIR)) {
    fs.rmSync(OUT_DIR, { recursive: true, force: true });
  }
  fs.mkdirSync(OUT_DIR, { recursive: true });

  const recorderResult = await esbuild.build({
    ...base,
    entryPoints: [path.resolve(__dirname, "./src/Index.ts")],
    outfile: path.join(OUT_DIR, "recorder.js"),
    globalName: "OneUptimeReplay",
  });

  /*
   * The loader gets no globalName: it is pure side effect, and giving it
   * the same global as the artifact would let the stub overwrite the real
   * API object depending on load order.
   */
  const loaderResult = await esbuild.build({
    ...base,
    entryPoints: [path.resolve(__dirname, "./src/Loader.ts")],
    outfile: path.join(OUT_DIR, "loader.js"),
  });

  const recorderPath = path.join(OUT_DIR, "recorder.js");
  const loaderPath = path.join(OUT_DIR, "loader.js");

  const recorderSizes = assertBundleHygiene(
    recorderPath,
    RECORDER_MAX_BYTES,
    RECORDER_MAX_GZIP_BYTES,
  );
  const loaderSizes = assertBundleHygiene(
    loaderPath,
    LOADER_MAX_BYTES,
    LOADER_MAX_GZIP_BYTES,
  );

  const recorderIntegrity = getSriHash(recorderPath);
  const loaderIntegrity = getSriHash(loaderPath);

  /*
   * The manifest is what the config endpoint reads to tell a live recorder
   * which artifact to load, and what integrity attribute to put on
   * the injected script tag.
   *
   * The public locator is always `latest`. Its response is `no-store`, so a
   * new build replaces the bytes at that stable URL without allowing a
   * browser or intermediary to reuse an older response against this SRI.
   */
  const manifest = {
    recorderVersion: LATEST_RECORDER_VERSION,
    rrwebVersion: packageJson.dependencies.rrweb,
    files: {
      "recorder.js": {
        bytes: recorderSizes.fileBytes,
        gzipBytes: recorderSizes.gzipBytes,
        integrity: recorderIntegrity,
      },
      "loader.js": {
        bytes: loaderSizes.fileBytes,
        gzipBytes: loaderSizes.gzipBytes,
        integrity: loaderIntegrity,
      },
    },
  };

  fs.writeFileSync(
    path.join(OUT_DIR, "manifest.json"),
    `${JSON.stringify(manifest, null, 2)}\n`,
  );

  if (isAnalyze) {
    console.log(
      await esbuild.analyzeMetafile(recorderResult.metafile, {
        verbose: false,
      }),
    );
    fs.writeFileSync(
      path.join(OUT_DIR, "metafile.json"),
      JSON.stringify(recorderResult.metafile, null, 2),
    );
  }

  void loaderResult;

  console.log(
    `✅ BrowserRecorder build complete — recorder.js ${recorderSizes.codeBytes} bytes ` +
      `(${recorderSizes.gzipBytes} gzip), loader.js ${loaderSizes.codeBytes} bytes ` +
      `(${loaderSizes.gzipBytes} gzip)`,
  );
}

/*
 * Only build when run as a script. Requiring this file (which
 * Tests/BundleHygiene.test.ts does, to unit-test the Common allow-list plugin
 * without paying for a full build) must not kick off a build as a side
 * effect. The Dockerfile and package.json still invoke it as a script, so the
 * exact file under test is the exact file that ships.
 */
if (require.main === module) {
  buildAll().catch((error) => {
    console.error("❌ BrowserRecorder build failed:", error);
    process.exit(1);
  });
}

module.exports = {
  ALLOWED_COMMON_FILES,
  ALLOWED_COMMON_PREFIXES,
  COMMON_ROOT,
  LATEST_RECORDER_VERSION,
  RECORDER_VERSION_PATTERN,
  RECORDER_MAX_GZIP_BYTES,
  LOADER_MAX_GZIP_BYTES,
  buildAll,
  createCommonRumInlinePlugin,
  resolveCommonEscape,
};
