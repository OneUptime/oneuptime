/**
 * Shared esbuild configuration factory for OneUptime frontend services
 * This creates consistent build configurations across all services
 */

const esbuild = require("esbuild");
const path = require("path");
const fs = require("fs");
const crypto = require("crypto");
const dotenv = require("dotenv");
const { createMermaidSourcePlugin } = require("./esbuild-mermaid");
const {
  planLocaleAreas,
  planSpelledLocales,
  getLocaleShardFiles,
  describeLocaleAreaPlan,
  describeSpelledPlan,
} = require("./esbuild-locale-areas");
const { createSingleCopyPlugin } = require("./esbuild-single-copy");
const { createTimezoneDataPlugin } = require("./esbuild-timezone-data");
const {
  buildTailwindStylesheet,
  createTailwindWatchPlugin,
} = require("./esbuild-tailwind");
const { precompressBuild } = require("./esbuild-precompress");
const { createPrivateKeyTextPlugin } = require("./esbuild-private-key-text");

function createBufferInBrowserPlugin() {
  const bufferEntry = require.resolve("buffer/");

  return {
    name: "oneuptime-buffer-in-browser",
    setup(build) {
      build.onResolve({ filter: /^buffer$/ }, () => {
        return {
          path: bufferEntry,
          sideEffects: false,
        };
      });
    },
  };
}

function createRefractorCompatibilityPlugin() {
  const candidateRoots = [
    path.resolve(__dirname, "../node_modules/refractor"),
    path.resolve(__dirname, "../../../node_modules/refractor"),
  ];

  const refractorRoot = candidateRoots.find((packagePath) =>
    fs.existsSync(packagePath),
  );

  if (!refractorRoot) {
    throw new Error(
      "Unable to locate refractor package for esbuild compatibility plugin.",
    );
  }

  return {
    name: "refractor-compatibility",
    setup(build) {
      build.onResolve({ filter: /^refractor\/lib\// }, (args) => {
        const relativePath = args.path.replace(/^refractor\/lib\//, "");
        const candidatePath = path.join(
          refractorRoot,
          "lib",
          `${relativePath}.js`,
        );
        return { path: candidatePath };
      });

      build.onResolve({ filter: /^refractor\/lang\// }, (args) => {
        const relativePath = args.path.replace(/^refractor\/lang\//, "");
        const filename = relativePath.endsWith(".js")
          ? relativePath
          : `${relativePath}.js`;
        const candidatePath = path.join(refractorRoot, "lang", filename);
        return { path: candidatePath };
      });
    },
  };
}

const isCSSWhitespace = (character) => {
  return /^[ \t\n\r\f]$/.test(character);
};

const isCSSNameCharacter = (character) => {
  return /^[A-Za-z0-9_\-\\]$/.test(character) || character >= "\u0080";
};

/*
 * A stylesheet without its comments. createCSSPlugin puts each stylesheet in
 * the bundle as a string, which the minifier leaves as it is, so every page
 * downloaded every comment of Theme.css and the others (27 KB of them in
 * Theme.css alone) before it drew - about 11 KiB gzipped on the sign-in page
 * (packages/Common/Scripts/first-load-budgets.js).
 *
 * Only what the CSS syntax calls a comment comes out (CSS Syntax Level 3,
 * section 4): not a "/*" inside a string, an unquoted url( or after a
 * backslash. A license (a comment that starts "/*!" or holds @license or
 * @preserve, as esbuild keeps in JavaScript) stays. Everything else stays as
 * written, but for two things: a comment alone on its lines goes with them,
 * and one with no space on either side becomes an empty comment, since
 * taking it out would join its two sides into one token (a, a comment and
 * b would read as the one name ab).
 */
function removeCSSComments(css) {
  let output = "";
  let copiedUpTo = 0;
  let index = 0;

  while (index < css.length) {
    const character = css[index];

    if (character === "\\") {
      index += 2;
      continue;
    }

    // A string runs to its closing quote, or to a newline it does not escape.
    if (character === '"' || character === "'") {
      index += 1;

      while (
        index < css.length &&
        css[index] !== character &&
        !/^[\n\r\f]$/.test(css[index])
      ) {
        index += css[index] === "\\" ? 2 : 1;
      }

      index += 1;
      continue;
    }

    // An unquoted url( runs to its closing parenthesis.
    if (
      (character === "u" || character === "U") &&
      css.slice(index, index + 4).toLowerCase() === "url(" &&
      (index === 0 || !isCSSNameCharacter(css[index - 1]))
    ) {
      index += 4;

      while (index < css.length && isCSSWhitespace(css[index])) {
        index += 1;
      }

      if (css[index] !== '"' && css[index] !== "'") {
        while (index < css.length && css[index] !== ")") {
          index += css[index] === "\\" ? 2 : 1;
        }
      }

      continue;
    }

    if (character !== "/" || css[index + 1] !== "*") {
      index += 1;
      continue;
    }

    const close = css.indexOf("*/", index + 2);
    const end = close === -1 ? css.length : close + 2;
    const comment = css.slice(index, end);

    if (
      comment.startsWith("/*!") ||
      comment.includes("@license") ||
      comment.includes("@preserve")
    ) {
      index = end;
      continue;
    }

    output += css.slice(copiedUpTo, index);
    copiedUpTo = end;
    index = end;

    let lineStart = output.length;

    while (lineStart > 0 && /^[ \t]$/.test(output[lineStart - 1])) {
      lineStart -= 1;
    }

    let lineEnd = end;

    while (lineEnd < css.length && /^[ \t]$/.test(css[lineEnd])) {
      lineEnd += 1;
    }

    const isAloneOnItsLines =
      (lineStart === 0 || output[lineStart - 1] === "\n") &&
      (lineEnd === css.length || css[lineEnd] === "\n");

    if (isAloneOnItsLines) {
      output = output.slice(0, lineStart);
      copiedUpTo = Math.min(lineEnd + 1, css.length);
      continue;
    }

    if (
      output.length > 0 &&
      end < css.length &&
      !isCSSWhitespace(output[output.length - 1]) &&
      !isCSSWhitespace(css[end])
    ) {
      output += "/**/";
    }
  }

  return output + css.slice(copiedUpTo);
}

/*
 * CSS Plugin to handle CSS/SCSS files. With removeComments, each stylesheet
 * goes into the bundle without its comments (removeCSSComments).
 */
function createCSSPlugin(options = {}) {
  const { removeComments = false } = options;

  return {
    name: "css",
    setup(build) {
      build.onLoad({ filter: /\.s?css$/ }, async (args) => {
        const sass = require("sass");
        const fs = require("fs");

        let contents = fs.readFileSync(args.path, "utf8");

        // Compile SCSS to CSS if it's a SCSS file
        if (args.path.endsWith(".scss") || args.path.endsWith(".sass")) {
          try {
            const result = sass.compile(args.path);
            contents = result.css;
          } catch (error) {
            console.error(`SCSS compilation error in ${args.path}:`, error);
            throw error;
          }
        }

        if (removeComments) {
          contents = removeCSSComments(contents);
        }

        // Return CSS as a string that will be injected into the page
        return {
          contents: `
            const style = document.createElement('style');
            style.textContent = ${JSON.stringify(contents)};
            document.head.appendChild(style);
          `,
          loader: "js",
        };
      });
    },
  };
}

/*
 * The files a module imports for their address: images and fonts. The
 * import is a URL to put in an <img>, a srcset or a stylesheet.
 */
const ASSET_MIME_TYPES = {
  ".png": "image/png",
  ".jpg": "image/jpeg",
  ".jpeg": "image/jpeg",
  ".gif": "image/gif",
  ".svg": "image/svg+xml",
  ".woff": "font/woff",
  ".woff2": "font/woff2",
  ".eot": "application/vnd.ms-fontobject",
  ".ttf": "font/ttf",
  ".otf": "font/otf",
};

// Their extensions, without the dot.
const ASSET_EXTENSIONS = Object.keys(ASSET_MIME_TYPES).map((extension) => {
  return extension.slice(1);
});

/*
 * The paths of those files, as the plugin asks esbuild for them. Written
 * out, as a pattern is: EsbuildAssetFiles.test.ts holds it to exactly the
 * extensions above.
 */
const ASSET_FILTER = /\.(png|jpe?g|gif|svg|woff2?|eot|ttf|otf)$/;

/*
 * Where a production build writes an imported file that is not inlined:
 * dist/assets/, named for its content as the chunks are. The App
 * (FrontendStaticFiles.ts), the ingress (the nginx template's hashed-file
 * locations) and the Dashboard's service worker keep it for a year. A
 * deploy that leaves the file unchanged leaves its address unchanged too,
 * so a browser keeps its copy.
 */
const CONTENT_HASHED_ASSET_NAMES = "assets/[name]-[hash]";

/*
 * An imported file smaller than this (1 KiB) stays in the bundle as a
 * data: URL, where a request of its own would cost about what it saves:
 * blank-profile.svg is 622 bytes. Above it, base64 adds a third to the
 * file and is hard for brotli to compress, and the bytes are downloaded
 * again with every deploy, inside a chunk named for its content.
 * OneUptime's wordmark (20,773 bytes) was 7,317 bytes of brotli in every
 * sign-in page's and header's bundle. As a file it is 4,893, and a repeat
 * visit loads it from the browser's cache (#12421).
 */
const INLINE_ASSET_LIMIT = 1024;

/*
 * Each imported image or font, as its address. A data: URL in the bundle
 * when the file is smaller than options.inlineLimit (INLINE_ASSET_LIMIT)
 * or when options.emitFiles is off. Otherwise a file of its own, written
 * where the build's assetNames says (CONTENT_HASHED_ASSET_NAMES), and the
 * import is publicPath plus that name.
 *
 * createConfig turns emitFiles on for production builds only. A
 * development build keeps data: URLs: the E2E fixtures build in
 * development mode, and their servers answer every file under /dist/ as a
 * script.
 */
function createFileLoaderPlugin(options = {}) {
  const emitFiles = options.emitFiles === true;
  const inlineLimit =
    typeof options.inlineLimit === "number"
      ? options.inlineLimit
      : INLINE_ASSET_LIMIT;

  return {
    name: "file-loader",
    setup(build) {
      build.onLoad({ filter: ASSET_FILTER }, async (args) => {
        const contents = await fs.promises.readFile(args.path);

        if (emitFiles && contents.length >= inlineLimit) {
          return { contents: contents, loader: "file" };
        }

        const mimeType =
          ASSET_MIME_TYPES[path.extname(args.path).toLowerCase()] ||
          "application/octet-stream";
        const dataUrl = `data:${mimeType};base64,${contents.toString("base64")}`;

        return {
          contents: `export default ${JSON.stringify(dataUrl)};`,
          loader: "js",
        };
      });
    },
  };
}

// Tailwind's Play CDN build, copied out of Common next to the bundle.
//
// It used to be committed once per frontend - five byte-identical copies of a
// 684 KB minified file, each one its own set of code-scanning alerts to
// triage. The server-rendered pages (docs, the API reference, the on-call and
// SSO message views) needed a copy too, and adding a sixth is not a thing
// worth doing. Common/Static/Vendor is now the only copy in the tree:
// the services mount it at /oneuptime-assets, and the frontends get it copied
// in here, at the path their index.ejs already asks for.
//
// The filename carries the version, so it stays in the URL - changing it would
// mean editing five index.ejs files to match, and getting one wrong is an
// unstyled page.
const TAILWIND_FILENAME = "tailwind-3.4.5.js";

// Left and right follow the reading direction (Styles/TailwindReadingDirection.js):
// every index.ejs loads it right after the runtime and hands it its config.
const TAILWIND_READING_DIRECTION_FILENAME = "tailwind-reading-direction.js";

// Where copyTailwindAsset puts its files, for a build in `outdir`.
function tailwindAssetPaths(outdir) {
  return [TAILWIND_FILENAME, TAILWIND_READING_DIRECTION_FILENAME].map(
    (fileName) => {
      return path.resolve(path.dirname(outdir), "assets/js", fileName);
    },
  );
}

function copyTailwindAsset(outdir) {
  const source = path.resolve(
    __dirname,
    "..",
    "Static",
    "Vendor",
    "tailwind",
    TAILWIND_FILENAME,
  );

  const destination = path.resolve(
    path.dirname(outdir),
    "assets/js",
    TAILWIND_FILENAME,
  );

  fs.mkdirSync(path.dirname(destination), { recursive: true });
  fs.copyFileSync(source, destination);

  fs.copyFileSync(
    path.resolve(__dirname, "Styles", "TailwindReadingDirection.js"),
    path.resolve(
      path.dirname(outdir),
      "assets/js",
      TAILWIND_READING_DIRECTION_FILENAME,
    ),
  );
}

// Which build a browser tab runs, and which one the server serves now.
//
// A tab keeps running the build it loaded, and every deploy replaces the
// content-hashed chunks it fetches pages from, so a tab opened before a
// deploy asks for chunks the server no longer has. To notice the new
// version before that happens, the tab has to know which build it runs and
// ask the server which build it serves (Common/UI/Utils/NewVersion).
//
// build() and watch() below give every build an id, write it into the bundle
// (the __ONEUPTIME_BUILD_ID__ define) and into build.json next to the
// bundle, which is served as a static file from the same place as the
// chunks. The id is new for every build, so two builds of one commit - the
// Community and the Enterprise image's Dashboard - never pass for each
// other; one image's pods all serve the same file.
//
// createConfig() adds neither, so a bundle built from it some other way (the
// offline E2E fixtures call esbuild.build directly) has no id, and its page
// never asks for build.json.
const BUILD_MANIFEST_FILENAME = "build.json";
const BUILD_ID_DEFINE = "__ONEUPTIME_BUILD_ID__";
const BUILD_MANIFEST_URL_DEFINE = "__ONEUPTIME_BUILD_MANIFEST_URL__";
const BUILD_ID_PATTERN = /^[A-Za-z0-9._-]{1,128}$/;

// ONEUPTIME_FRONTEND_BUILD_ID names the build instead (tests and fixtures).
function createBuildId(environment) {
  const env = environment || process.env;
  const requested = (env.ONEUPTIME_FRONTEND_BUILD_ID || "").trim();

  if (requested) {
    if (!BUILD_ID_PATTERN.test(requested)) {
      throw new Error(
        `ONEUPTIME_FRONTEND_BUILD_ID must be 1-128 letters, digits, dots, dashes or underscores, not ${JSON.stringify(requested)}.`,
      );
    }

    return requested;
  }

  const version = (env.APP_VERSION || "").trim().replace(/[^A-Za-z0-9.]/g, "");
  const gitSha = (env.GIT_SHA || "").trim().replace(/[^A-Za-z0-9]/g, "");

  return [
    version || "dev",
    gitSha.slice(0, 12) || "local",
    crypto.randomBytes(6).toString("hex"),
  ].join("-");
}

// Writes the build's id into the bundle and says where build.json is.
function applyBuildIdentity(config, buildId) {
  config.define = {
    ...(config.define || {}),
    [BUILD_ID_DEFINE]: JSON.stringify(buildId),
    [BUILD_MANIFEST_URL_DEFINE]: JSON.stringify(
      `${config.publicPath || "/dist/"}${BUILD_MANIFEST_FILENAME}`,
    ),
  };

  return config;
}

/*
 * build.json: the build's id, its version and commit, and - where build()
 * wrote it - the name of its entry file (`entry`, getEntryFileName), which
 * the server reads to name the entry in the frontend's pages
 * (Common/Server/Utils/FrontendEntryScript.ts). watch() names none: it
 * writes this before its first build, and its entry is Index.js.
 */
function writeBuildManifest(outdir, buildId, environment, entry) {
  const env = environment || process.env;

  fs.mkdirSync(outdir, { recursive: true });
  fs.writeFileSync(
    path.join(outdir, BUILD_MANIFEST_FILENAME),
    `${JSON.stringify(
      {
        buildId: buildId,
        version: env.APP_VERSION || "",
        gitSha: env.GIT_SHA || "",
        ...(entry ? { entry: entry } : {}),
      },
      null,
      2,
    )}\n`,
  );
}

/*
 * A production build names its entry for its content, as esbuild names every
 * chunk: Index-<HASH>.js (#12411). Index.js, the same name in every build,
 * could never be kept - a browser kept running the build it had - so the
 * ingress sent it with no-store, and every page load downloaded it in full:
 * 174 KiB of brotli for the Dashboard and 316 KiB for the Admin Dashboard.
 * Named for its content, it is kept for a year like every chunk, by the App
 * (IMMUTABLE_DIST_CHUNK_PATTERN, App/FeatureSet/Frontend/
 * FrontendStaticFiles.ts), by Nginx and by the Dashboard's service worker.
 * The page that loads it is never kept, and names the entry build.json
 * names (writeBuildManifest), so a deploy's pages load its new entry.
 *
 * A development build keeps Index.js, which is asked for again on every
 * load: watch() rewrites it on every save, in a folder it never empties.
 */
const CONTENT_HASHED_ENTRY_NAMES = "[dir]/[name]-[hash]";

/*
 * The name of the file esbuild wrote for the build's one entry point, from
 * its metafile, or null. Every chunk a page loads lazily has an entry point
 * of its own there too, so it is told by the entry point's path, as the
 * metafile writes it: relative to the build's working directory.
 */
function getEntryFileName(metafile, config) {
  const entryPoints = Array.isArray(config.entryPoints)
    ? config.entryPoints
    : [];

  if (
    !metafile ||
    entryPoints.length !== 1 ||
    typeof entryPoints[0] !== "string"
  ) {
    return null;
  }

  const workingDirectory = config.absWorkingDir || process.cwd();
  const entryPoint = path
    .relative(workingDirectory, path.resolve(workingDirectory, entryPoints[0]))
    .split(path.sep)
    .join("/");
  const output = Object.keys(metafile.outputs).find((name) => {
    return (
      metafile.outputs[name].entryPoint === entryPoint && name.endsWith(".js")
    );
  });

  return output ? path.basename(output) : null;
}

// Read environment variables from .env file
function readEnvFile(pathToFile) {
  if (!fs.existsSync(pathToFile)) {
    console.warn(`Environment file not found: ${pathToFile}`);
    return {};
  }

  const parsed = dotenv.config({ path: pathToFile }).parsed || {};
  const env = {};

  for (const key in parsed) {
    env[`process.env.${key}`] = JSON.stringify(parsed[key]);
  }

  return env;
}

function resolvePackageRoot(packageName) {
  const resolutionPaths = [
    process.cwd(),
    __dirname,
    path.resolve(__dirname, ".."),
    path.resolve(__dirname, "../../.."),
  ];

  for (const resolutionPath of resolutionPaths) {
    try {
      const packageJsonPath = require.resolve(`${packageName}/package.json`, {
        paths: [resolutionPath],
      });

      return path.dirname(packageJsonPath);
    } catch (error) {
      continue;
    }
  }

  throw new Error(
    `Unable to locate ${packageName} package for esbuild alias resolution.`,
  );
}

/**
 * Resolve a package SUBPATH (e.g. "react-router/dom") to the file its exports
 * map publishes, or null when the installed version publishes no such subpath.
 *
 * Needed because esbuild's `alias` matches path prefixes: an entry for
 * "react-router" also rewrites "react-router/dom" to "<root>/dom", a directory
 * that does not exist on disk because the subpath only exists in the package's
 * exports map. Aliasing the subpath explicitly, to the file it really resolves
 * to, is what keeps the prefix alias from swallowing it.
 *
 * Returns null rather than throwing: the subpath is only present from
 * react-router 7 onward, and a version without it needs no alias at all
 * because nothing imports it.
 */
function resolvePackageSubpath(packageName, subpath) {
  const specifier = `${packageName}/${subpath}`;

  const resolutionPaths = [
    process.cwd(),
    __dirname,
    path.resolve(__dirname, ".."),
    path.resolve(__dirname, "../../.."),
  ];

  for (const resolutionPath of resolutionPaths) {
    try {
      return require.resolve(specifier, { paths: [resolutionPath] });
    } catch (error) {
      continue;
    }
  }

  return null;
}

/**
 * Create esbuild configuration for a service
 * @param {Object} options - Configuration options
 * @param {string} options.serviceName - Name of the service (dashboard, accounts, admin, status-page)
 * @param {string} options.publicPath - Public path for assets
 * @param {string} [options.entryPoint] - Entry point file (defaults to './src/Index.tsx')
 * @param {string} [options.outdir] - Output directory (defaults to './public/dist')
 * @param {Object} [options.additionalDefines] - Additional define variables
 * @param {Array} [options.additionalExternal] - Additional external modules
 * @param {Object} [options.additionalAlias] - Additional aliases
 * @param {Array} [options.additionalPlugins] - Additional esbuild plugins, run after the shared ones
 */
function createConfig(options) {
  const {
    serviceName,
    publicPath,
    entryPoint = "./src/Index.tsx",
    outdir = "./public/dist",
    additionalDefines = {},
    additionalExternal = [],
    additionalAlias = {},
    additionalPlugins = [],
  } = options;

  const isDev = process.env.NODE_ENV !== "production";
  const isAnalyze = process.env.analyze === "true";
  const reactRoot = resolvePackageRoot("react");
  const reactDomRoot = resolvePackageRoot("react-dom");
  const reactRouterRoot = resolvePackageRoot("react-router");
  const reactRouterDomSubpath = resolvePackageSubpath("react-router", "dom");
  const reactRouterDomRoot = resolvePackageRoot("react-router-dom");
  const reactI18nextRoot = resolvePackageRoot("react-i18next");
  const i18nextRoot = resolvePackageRoot("i18next");

  return {
    entryPoints: [entryPoint],
    bundle: true,
    outdir,
    format: "esm",
    platform: "browser",
    /*
     * ES2020, as the source writes it (#12418): optional chaining, ??,
     * object spread and rest, async generators and a catch without a
     * binding stay as written. For ES2017 esbuild rewrote each into
     * temporaries, conditionals and calls of its helpers, in every chunk.
     * ES2020 runs in Chrome and Edge from 80, Firefox from 74 and Safari
     * from 13.1, all from early 2020, and every first load already needed
     * Firefox 78 and Safari 16.4: it builds a regular expression with a
     * lookbehind as it starts (Common/Types/ReadingDirection.ts). A class
     * field is ES2022's, so one is set as before, by assignment, as
     * Common's and each frontend's tsconfig says. EsbuildTarget.test.ts.
     */
    target: "es2020",
    sourcemap: isDev ? "inline" : false,
    /*
     * Production bundles ship minified; development builds do not. The five
     * frontends were shipping unminified ESM - measured at 4,842,357 bytes for
     * one service's bundle, 2,636,716 after minification (-46% raw, -30%
     * gzipped). That is bandwidth on every cold page load, per user, plus the
     * bytes sitting in the image and in the registry.
     *
     * Dev stays unminified deliberately: the inline sourcemap above is only
     * half the story - readable output is what makes a stack trace in the
     * browser console point at something, and minifying would cost watch-mode
     * rebuild time for no benefit nobody is measuring locally.
     */
    minify: !isDev,
    /*
     * Insurance for the minified build. esbuild renames functions and classes
     * when minifying, which breaks anything reading `fn.name` or
     * `instance.constructor.name` at runtime - error classes that switch on
     * their own name, component displayName inference, decorator metadata.
     * Keeping names costs a few KB and removes an entire category of
     * production-only failure that no test would catch.
     */
    keepNames: true,
    /*
     * Letters outside ASCII written as they are, not as \u escapes (#8650).
     * Each frontend loads what this builds as module scripts, which a
     * browser always reads as UTF-8, from pages that declare UTF-8. Escaped,
     * a Persian, Arabic, Russian or Hindi letter took six bytes where UTF-8
     * takes two, and their locale chunks were twice the size of the words
     * they carry: Persian's 16.3 MB for 8.1 MB.
     */
    charset: "utf8",
    treeShaking: true,
    splitting: true,
    publicPath,
    // An imported image or font a production build writes as a file of its own.
    assetNames: CONTENT_HASHED_ASSET_NAMES,
    define: {
      "process.env.NODE_ENV": JSON.stringify(
        isDev ? "development" : "production",
      ),
      ...additionalDefines,
    },
    external: ["react-native-sqlite-storage", ...additionalExternal],
    inject: [path.resolve(__dirname, "BufferInBrowser.ts")],
    alias: {
      react: reactRoot,
      // Shared controls use portals while the entry point uses react-dom/client.
      // Resolve both to one renderer even when each package installs its own copy.
      "react-dom": reactDomRoot,
      "react/jsx-runtime": path.join(reactRoot, "jsx-runtime.js"),
      "react/jsx-dev-runtime": path.join(reactRoot, "jsx-dev-runtime.js"),
      // Public dashboards reuse widgets from the private dashboard package.
      // Their links must share the router context installed by the entry app.
      "react-router": reactRouterRoot,
      /*
       * react-router-dom 7 re-exports from "react-router/dom". The prefix
       * alias above would rewrite that to "<reactRouterRoot>/dom", which is
       * not a path on disk, and the bundle fails to build entirely. Point the
       * subpath at the file its exports map names - the same shape as the
       * react/jsx-runtime entries above.
       */
      ...(reactRouterDomSubpath
        ? { "react-router/dom": reactRouterDomSubpath }
        : {}),
      "react-router-dom": reactRouterDomRoot,
      // Force a single instance of i18next/react-i18next so that translations
      // initialized in the service entry are visible to Common UI components.
      // Without this, Common's own node_modules copy gets a separate, never-
      // initialized i18n singleton and useTranslation() returns the raw key.
      "react-i18next": reactI18nextRoot,
      i18next: i18nextRoot,
      ...additionalAlias,
    },
    plugins: [
      /*
       * mermaid from its ES module source, so katex and its other
       * dependencies come from node_modules (see esbuild-mermaid.js).
       */
      createMermaidSourcePlugin(),
      createRefractorCompatibilityPlugin(),
      /*
       * moment-timezone's time zone database from 1970 on, not its whole
       * history (see esbuild-timezone-data.js, #12417). Before the
       * single-copy plugin, which would otherwise answer a frontend's own
       * import of the package first; the install it picks is the one this
       * plugin loads the core and the data from.
       */
      createTimezoneDataPlugin(),
      /*
       * Marks Common's browser `buffer` polyfill side-effect-free so
       * `inject: [BufferInBrowser.ts]` only bundles `buffer` when a module
       * actually references `Buffer`, and tree-shakes it out otherwise.
       */
      createBufferInBrowserPlugin(),
      /*
       * One copy of each package Common installs: a frontend's own import of
       * one (recharts, reactflow, ...) takes Common's copy when it can stand
       * in, rather than bundling a second (see esbuild-single-copy.js).
       */
      createSingleCopyPlugin(),
      /*
       * A stylesheet is a string in the bundle, which minifying leaves as
       * written: a production build takes its comments out instead. A
       * development build keeps them, as it keeps the code readable.
       */
      createCSSPlugin({ removeComments: !isDev }),
      /*
       * An image or font: a production build writes one of 1 KiB or more as
       * a file named for its content, a development build inlines it.
       */
      createFileLoaderPlugin({ emitFiles: !isDev }),
      /*
       * The words "PRIVATE KEY", which a company's security gateway may take
       * for a key and cut out of a script with the code beside them: a
       * production build escapes the space between them, so a page reads
       * them and a gateway does not (see esbuild-private-key-text.js, #21995).
       */
      createPrivateKeyTextPlugin({ enabled: !isDev }),
      ...additionalPlugins,
    ],
    loader: {
      ".tsx": "tsx",
      ".ts": "ts",
      ".jsx": "jsx",
      ".js": "js",
      ".json": "json",
    },
    resolveExtensions: [".tsx", ".ts", ".jsx", ".js", ".json", ".css", ".scss"],
    metafile: isAnalyze,
  };
}

/*
 * The Tailwind stylesheet a frontend's pages link (esbuild-tailwind.js),
 * when its esbuild.config.js asks build() or watch() for one:
 *
 *   build(config, "Dashboard", {
 *     tailwind: { config: require("./tailwind.config.js"), views: [...] },
 *   });
 *
 * It is compiled from the bundle's inputs, so the build keeps esbuild's
 * metafile whether or not it is analysed.
 */
function getTailwindOptions(options) {
  return options && options.tailwind ? options.tailwind : null;
}

/**
 * Build function that handles the build process
 * @param {Object} config - esbuild configuration
 * @param {string} serviceName - Name of the service for logging
 * @param {Object} [options] - { tailwind: { config, views } } for the frontend's stylesheet
 */
async function build(config, serviceName, options) {
  const isAnalyze = process.env.analyze === "true";
  const tailwind = getTailwindOptions(options);
  let buildId;

  try {
    buildId = createBuildId();
    applyBuildIdentity(config, buildId);
  } catch (error) {
    console.error(`❌ ${serviceName} build failed:`, error);
    process.exit(1);
  }

  // Clean the output directory before building to remove stale content-hashed chunks.
  if (config.outdir && fs.existsSync(config.outdir)) {
    fs.rmSync(config.outdir, { recursive: true, force: true });
    fs.mkdirSync(config.outdir, { recursive: true });
    console.log(`🧹 Cleaned output directory: ${config.outdir}`);
  }

  // A production build's entry, named for its content (CONTENT_HASHED_ENTRY_NAMES).
  if (process.env.NODE_ENV === "production" && !config.entryNames) {
    config.entryNames = CONTENT_HASHED_ENTRY_NAMES;
  }

  // Which file the entry went to, for build.json, and what the stylesheet is compiled from.
  config.metafile = true;

  try {
    /*
     * A production build ships a language in parts, by the areas its code
     * loads lazily, where its locales plugin asks (the Dashboard's): read
     * from a first build of the same bundle, which writes nothing
     * (esbuild-locale-areas.js). A development build ships it whole.
     */
    const plan = config.minify ? await planLocaleAreas(esbuild, config) : null;

    if (plan) {
      console.log(
        `🌐 ${serviceName} languages: ${describeLocaleAreaPlan(plan)}`,
      );
      // Which files the shards went to: the metafile names them.
      config.metafile = true;
    }

    /*
     * Or it ships only the words of a language that its own code spells,
     * where its locales plugin asks for that (the public dashboard's, which
     * draws the Dashboard's widgets, #22102): read in the same way. So does
     * a development build of it: its 17 languages whole would be 345 MB to
     * write again each time a file is saved.
     */
    const spelledPlan = await planSpelledLocales(esbuild, config);

    if (spelledPlan) {
      console.log(
        `🌐 ${serviceName} languages: ${describeSpelledPlan(spelledPlan)}`,
      );
    }

    const result = await esbuild.build(config);

    copyTailwindAsset(config.outdir);
    console.log(`📦 Copied Tailwind for ${serviceName}`);

    if (tailwind) {
      const stylesheet = await buildTailwindStylesheet({
        metafile: result.metafile,
        workingDirectory: config.absWorkingDir || process.cwd(),
        outdir: config.outdir,
        tailwind: tailwind,
      });
      console.log(`🎨 ${serviceName} stylesheet ${stylesheet.describe()}`);
    }

    /*
     * A production build's files, and Tailwind's runtime beside them, each
     * compressed once here - brotli and gzip - rather than by the ingress for
     * every visitor (esbuild-precompress.js, #12392).
     */
    if (process.env.NODE_ENV === "production") {
      const precompressed = await precompressBuild({
        outdir: config.outdir,
        alsoFiles: tailwindAssetPaths(config.outdir),
        /*
         * A language's shards, compressed as it was whole (#12408): the
         * core a page waits for as hard as brotli can.
         */
        largeFileParts: plan
          ? getLocaleShardFiles(
              result.metafile,
              config.absWorkingDir || process.cwd(),
            )
          : [],
      });
      console.log(`🗜️  ${serviceName} ${precompressed.describe()}`);
    }

    // Last, so a server never names a build whose files are not all there.
    const entry = getEntryFileName(result.metafile, config);

    writeBuildManifest(config.outdir, buildId, undefined, entry);
    console.log(
      `🏷️  ${serviceName} build ${buildId}${entry ? `, entry ${entry}` : ""}`,
    );

    if (isAnalyze && result.metafile) {
      const analyzeText = await esbuild.analyzeMetafile(result.metafile);
      console.log(`\n📊 Bundle analysis for ${serviceName}:`);
      console.log(analyzeText);

      // Write metafile for external analysis tools
      const metafilePath = path.join(config.outdir, "metafile.json");
      fs.writeFileSync(metafilePath, JSON.stringify(result.metafile, null, 2));
      console.log(`📝 Metafile written to: ${metafilePath}`);
    }

    console.log(`✅ ${serviceName} build completed successfully`);
  } catch (error) {
    console.error(`❌ ${serviceName} build failed:`, error);
    process.exit(1);
  }
}

/**
 * Watch function that handles the watch process
 * @param {Object} config - esbuild configuration
 * @param {string} serviceName - Name of the service for logging
 * @param {Object} [options] - { tailwind: { config, views } } for the frontend's stylesheet
 */
async function watch(config, serviceName, options) {
  const tailwind = getTailwindOptions(options);

  try {
    // One id for the whole watch: a rebuild on save is not a new version.
    const buildId = createBuildId();

    applyBuildIdentity(config, buildId);
    writeBuildManifest(config.outdir, buildId);

    // The stylesheet again after each build, from the files it changed.
    if (tailwind) {
      config.metafile = true;
      config.plugins = [
        ...(config.plugins || []),
        createTailwindWatchPlugin({
          serviceName: serviceName,
          workingDirectory: config.absWorkingDir || process.cwd(),
          outdir: config.outdir,
          tailwind: tailwind,
        }),
      ];
    }

    const context = await esbuild.context(config);

    // The copy does not read the built output, so it can run before the
    // first build instead of forcing an extra one just to have something to
    // inspect. context.watch() does the initial build on its own.
    copyTailwindAsset(config.outdir);
    console.log(`📦 Copied Tailwind for ${serviceName}`);

    await context.watch();
    console.log(`👀 Watching ${serviceName} for changes...`);
  } catch (error) {
    console.error(`❌ ${serviceName} watch failed:`, error);
    process.exit(1);
  }
}

module.exports = {
  createConfig,
  build,
  watch,
  createCSSPlugin,
  // Exported so Common/Tests can run it on stylesheets of their own.
  removeCSSComments,
  createFileLoaderPlugin,
  // Exported so the App's tests can hold the caching rules to every one of them.
  ASSET_EXTENSIONS,
  ASSET_FILTER,
  CONTENT_HASHED_ASSET_NAMES,
  INLINE_ASSET_LIMIT,
  readEnvFile,
  // Exported so Common/Tests can run it, rather than assert on its source.
  copyTailwindAsset,
  tailwindAssetPaths,
  TAILWIND_FILENAME,
  TAILWIND_READING_DIRECTION_FILENAME,
  createBuildId,
  applyBuildIdentity,
  writeBuildManifest,
  BUILD_MANIFEST_FILENAME,
  BUILD_ID_DEFINE,
  BUILD_MANIFEST_URL_DEFINE,
  CONTENT_HASHED_ENTRY_NAMES,
  getEntryFileName,
};
