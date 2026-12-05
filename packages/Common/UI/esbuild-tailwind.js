/*
 * THE FRONTENDS' TAILWIND STYLESHEET, BUILT WITH THEIR BUNDLES (#12407).
 *
 * The five frontends drew every page with Tailwind's Play CDN runtime: a
 * 684 KB script in <head> that blocked the HTML parser, then compiled CSS
 * in the browser, and from then on watched the whole document and compiled
 * again whenever a class it had not seen appeared. build() and watch() in
 * esbuild-config.js now compile the stylesheet once, from what the bundle
 * is made of, and the page links it (App/FeatureSet/Frontend, Common/
 * Server/Views/Partials/TailwindStylesheet.ejs).
 *
 * What it is compiled from: Tailwind finds a class by reading the files
 * that spell it out. Here those are every script and stylesheet esbuild put
 * in the bundle (its metafile's inputs: the frontend's code, Common's,
 * ee/'s and the packages they import, as the runtime saw every class any
 * of them put in the page) and the frontend's views. JSON is left out: the
 * locale files are most of the bytes and carry no class, and a class a
 * translation carried would be drawn from the code that renders it. The
 * candidates are read with Tailwind's own extractor, line by line as it
 * reads them itself, and the stylesheet compiled from them is the one
 * Tailwind compiles from the same files; reading them here lets the work
 * be spread over a few threads and, in watch mode, done again only for the
 * files a save changed.
 *
 * A class some code puts together while it runs (a column count, a
 * container width) is spelled out nowhere, so the code declares every value
 * it can take, in a comment the build expands:
 *
 *   tailwind-runtime-classes: md:col-span-{1..12} [@container(min-width:{20..80..2}rem)]:{grid,w-auto}
 *
 * {a,b} is each of a and b, {1..12} each whole number from 1 to 12, and
 * {18.75..237.5..8.75} each step of 8.75 from 18.75 to 237.5.
 * Common/Tests/UI/TailwindRuntimeClassesGuard.test.ts holds what each
 * helper can put together to what it declares, and finds code that puts a
 * class together without declaring it.
 *
 * What it is compiled with: the frontend's own config (tailwind.config.js
 * beside its esbuild.config.js, the one its index.ejs hands the runtime
 * where nothing was built), left and right following the reading direction
 * (Styles/TailwindReadingDirection.js), and Autoprefixer for the browsers
 * the runtime prefixed for, as the docs' stylesheet is
 * (App/scripts/build-docs-tailwind.ts).
 *
 * Tailwind, PostCSS and Autoprefixer are Common's dev dependencies, read
 * only while a build runs: the App image prunes them, and its server never
 * loads this file.
 */

const crypto = require("crypto");
const fs = require("fs");
const os = require("os");
const path = require("path");

// The runtime's input: Tailwind's three layers, nothing else.
const TAILWIND_INPUT_CSS =
  "@tailwind base;@tailwind components;@tailwind utilities;";

/*
 * The browsers Autoprefixer prefixes for: the ones the runtime's own copy of
 * browserslist's defaults named when it was built, written out so a newer
 * caniuse-lite does not change the stylesheet (App/scripts/
 * build-docs-tailwind.ts holds the docs to the same list).
 */
const RUNTIME_BROWSERS = [
  "and_chr 114",
  "and_uc 15.5",
  "chrome 114",
  "chrome 113",
  "chrome 109",
  "edge 114",
  "firefox 114",
  "ios_saf 16.5",
  "ios_saf 16.4",
  "ios_saf 16.3",
  "ios_saf 16.1",
  "opera 99",
  "safari 16.5",
  "samsung 21",
];

/*
 * The stylesheet's file name: named for its content, in the shape of
 * esbuild's own chunks (name-HASH.css, an upper-case hash), so everything
 * that knows a content-hashed bundle file treats it as one - the App's
 * static files and Nginx cache it for a year, the Dashboard's service
 * worker keeps it, and a deploy that removed it answers 404
 * (App/FeatureSet/Frontend/RouteReservations.ts).
 */
const STYLESHEET_HASH_LENGTH = 12;
const STYLESHEET_FILE_PATTERN = /^tailwind-[0-9A-F]{12}\.css$/;

function getStylesheetFileName(css) {
  const hash = crypto
    .createHash("sha256")
    .update(css)
    .digest("hex")
    .slice(0, STYLESHEET_HASH_LENGTH)
    .toUpperCase();

  return `tailwind-${hash}.css`;
}

// The files Tailwind reads: scripts and stylesheets, never JSON or images.
const CONTENT_FILE_PATTERN = /\.(?:[cm]?[jt]sx?|css|scss)$/i;

// A view's markup: a class written in an attribute may be entity-encoded.
const VIEW_FILE_PATTERN = /\.ejs$/i;

const MARKUP_ENTITIES = {
  amp: "&",
  lt: "<",
  gt: ">",
  quot: '"',
  "#39": "'",
};

function decodeMarkupEntities(content) {
  return content.replace(/&(amp|lt|gt|quot|#39);/g, (_entity, name) => {
    return MARKUP_ENTITIES[name] || "";
  });
}

/*
 * The files of a bundle Tailwind reads, as absolute paths, from esbuild's
 * metafile. An input in a namespace of a plugin's (a virtual module:
 * "locales:...", "<runtime>") is no file, and is left out.
 */
function getContentFiles(metafile, workingDirectory) {
  const files = new Set();

  for (const input of Object.keys((metafile && metafile.inputs) || {})) {
    if (/^[\w-]+:/.test(input) || input.startsWith("<")) {
      continue;
    }

    if (!CONTENT_FILE_PATTERN.test(input)) {
      continue;
    }

    files.add(path.resolve(workingDirectory || process.cwd(), input));
  }

  return Array.from(files).sort();
}

// Every .ejs file under some directories: a frontend's views and their partials.
function getViewFiles(directories) {
  const files = [];

  const walk = (directory) => {
    let entries;

    try {
      entries = fs.readdirSync(directory, { withFileTypes: true });
    } catch {
      return;
    }

    for (const entry of entries) {
      const full = path.join(directory, entry.name);

      if (entry.isDirectory()) {
        walk(full);
      } else if (VIEW_FILE_PATTERN.test(entry.name)) {
        files.push(full);
      }
    }
  };

  for (const directory of directories || []) {
    walk(directory);
  }

  return files.sort();
}

/*
 * The partials every frontend's index.ejs includes (the theme script, the
 * card drawn when its app cannot start, ...), beside the views it names.
 */
const COMMON_PARTIALS_DIRECTORY = path.resolve(
  __dirname,
  "..",
  "Server",
  "Views",
  "Partials",
);

function getViewDirectories(tailwind) {
  return [...((tailwind && tailwind.views) || []), COMMON_PARTIALS_DIRECTORY];
}

/*
 * THE DECLARATIONS.
 *
 * splitAtTopLevel splits at a separator that is not inside (), [] or {}:
 * a group's alternatives are split at its commas, but not at the comma of
 * grid-cols-[minmax(0,1fr)_auto].
 */
function splitAtTopLevel(text, separator) {
  const parts = [];
  let depth = 0;
  let start = 0;

  for (let index = 0; index < text.length; index++) {
    const character = text[index];

    if (character === "(" || character === "[" || character === "{") {
      depth++;
    } else if (character === ")" || character === "]" || character === "}") {
      depth--;
    } else if (character === separator && depth === 0) {
      parts.push(text.slice(start, index));
      start = index + 1;
    }
  }

  parts.push(text.slice(start));

  return parts;
}

const RANGE_PATTERN =
  /^(-?\d+(?:\.\d+)?)\.\.(-?\d+(?:\.\d+)?)(?:\.\.(\d+(?:\.\d+)?))?$/;

// A number as a template literal writes it: 27.5, not 27.500000000000004.
function formatNumber(value) {
  return String(Number(value.toFixed(6)));
}

// {1..12}, {20..80..2}, {18.75..246.25..8.75}: every step, both ends included.
function expandRange(match, group) {
  const start = Number(match[1]);
  const end = Number(match[2]);
  const step = match[3] === undefined ? 1 : Number(match[3]);

  if (!(step > 0) || end < start) {
    throw new Error(
      `tailwind-runtime-classes: {${group}} is no range: it needs a start no greater than its end and a step above 0.`,
    );
  }

  const values = [];

  for (let index = 0; start + index * step <= end + 1e-9; index++) {
    values.push(formatNumber(start + index * step));
  }

  return values;
}

/*
 * Every class a template stands for: each {a,b} group is each of its
 * alternatives, each {start..end..step} each of its numbers, and the
 * template is every way of choosing one from each group.
 */
function expandBraces(template) {
  const open = template.indexOf("{");

  if (open === -1) {
    if (template.includes("}")) {
      throw new Error(
        `tailwind-runtime-classes: ${template} closes a group it never opened.`,
      );
    }

    return [template];
  }

  let depth = 0;
  let close = -1;

  for (let index = open; index < template.length; index++) {
    if (template[index] === "{") {
      depth++;
    } else if (template[index] === "}") {
      depth--;

      if (depth === 0) {
        close = index;
        break;
      }
    }
  }

  if (close === -1) {
    throw new Error(
      `tailwind-runtime-classes: ${template} opens a group it never closes.`,
    );
  }

  const before = template.slice(0, open);
  const group = template.slice(open + 1, close);
  const after = expandBraces(template.slice(close + 1));
  const range = group.match(RANGE_PATTERN);
  let alternatives;

  if (range) {
    alternatives = expandRange(range, group);
  } else {
    alternatives = splitAtTopLevel(group, ",");

    if (alternatives.length < 2 || alternatives.some((part) => !part)) {
      throw new Error(
        `tailwind-runtime-classes: {${group}} needs two or more alternatives, or a range such as {1..12}.`,
      );
    }
  }

  const expanded = [];

  for (const alternative of alternatives) {
    for (const start of expandBraces(alternative)) {
      for (const end of after) {
        expanded.push(`${before}${start}${end}`);
      }
    }
  }

  return expanded;
}

const DECLARATION_MARKER = "tailwind-runtime-classes:";

// Every class a file declares, in each line that holds the marker.
function getDeclaredClasses(content) {
  const declared = [];

  if (!content.includes(DECLARATION_MARKER)) {
    return declared;
  }

  for (const line of content.split("\n")) {
    const at = line.indexOf(DECLARATION_MARKER);

    if (at === -1) {
      continue;
    }

    // Up to the end of a comment closed on the same line: */, -%> or -->.
    const templates = line
      .slice(at + DECLARATION_MARKER.length)
      .replace(/(?:\*\/|-?%>|-->).*$/, "")
      .trim()
      .split(/\s+/)
      .filter(Boolean);

    for (const template of templates) {
      declared.push(...expandBraces(template));
    }
  }

  return declared;
}

/*
 * The focus ring a locked or busy button draws while its wrapper has the
 * keyboard's focus: each focus-visible: class of the button, as
 * group-focus-visible/inert: (Components/Button/ButtonStates.ts,
 * getInertButtonFocusRingClassName). A button's classes are anyone's, so
 * every focus-visible: class the bundle holds has its twin.
 */
const FOCUS_VISIBLE_VARIANT = "focus-visible:";
const INERT_WRAPPER_FOCUS_VISIBLE_VARIANT = "group-focus-visible/inert:";

function getInertFocusRingTwins(candidates) {
  const twins = [];

  for (const candidate of candidates) {
    if (candidate.startsWith(FOCUS_VISIBLE_VARIANT)) {
      twins.push(
        `${INERT_WRAPPER_FOCUS_VISIBLE_VARIANT}${candidate.slice(
          FOCUS_VISIBLE_VARIANT.length,
        )}`,
      );
    }
  }

  return twins;
}

/*
 * Tailwind, PostCSS or Autoprefixer: Common's copy, or, in a checkout whose
 * Common was installed before they were its dependencies, the App's
 * (packages/App installs the same versions for the docs' stylesheet).
 */
function loadBuildPackage(specifier) {
  try {
    return require(specifier);
  } catch (error) {
    if (!error || error.code !== "MODULE_NOT_FOUND") {
      throw error;
    }
  }

  for (const from of [
    process.cwd(),
    path.resolve(__dirname, "..", "..", "App"),
  ]) {
    try {
      return require(require.resolve(specifier, { paths: [from] }));
    } catch {
      continue;
    }
  }

  throw new Error(
    `${specifier} is not installed. It is one of Common's dev dependencies: run npm install in packages/Common.`,
  );
}

/*
 * READING THE FILES.
 *
 * Tailwind's own extractor, given the separator and prefix of OneUptime's
 * configs (Tailwind's defaults: ":" and none).
 */
function createExtractor() {
  const { defaultExtractor } = loadBuildPackage(
    "tailwindcss/lib/lib/defaultExtractor",
  );

  return defaultExtractor({ tailwindConfig: { separator: ":", prefix: "" } });
}

/*
 * The candidates of some files, and the classes they declare. Each line is
 * read once, trimmed, as Tailwind reads content (expandTailwindAtRules):
 * a line already read in another file adds nothing new.
 */
function readFiles(files, extract) {
  const candidates = new Set();
  const declared = new Set();
  const seen = new Set();

  for (const file of files) {
    let content = fs.readFileSync(file, "utf8");

    if (VIEW_FILE_PATTERN.test(file)) {
      content = decodeMarkupEntities(content);
    }

    for (const declaredClass of getDeclaredClasses(content)) {
      declared.add(declaredClass);
    }

    for (let line of content.split("\n")) {
      line = line.trim();

      if (seen.has(line)) {
        continue;
      }

      seen.add(line);

      for (const match of extract(line)) {
        if (match !== "!*") {
          candidates.add(match);
        }
      }
    }
  }

  return { candidates: Array.from(candidates), declared: Array.from(declared) };
}

// Below this many bytes the files are read here: a thread would cost more.
const THREADED_BYTES = 8 * 1024 * 1024;
const MAX_THREADS = 4;

function getThreadCount(totalBytes) {
  if (totalBytes < THREADED_BYTES) {
    return 1;
  }

  const cores =
    typeof os.availableParallelism === "function"
      ? os.availableParallelism()
      : os.cpus().length;

  return Math.max(1, Math.min(MAX_THREADS, cores - 1));
}

// The files in `count` groups of about the same size, the largest first.
function splitBySize(files, sizes, count) {
  const groups = Array.from({ length: count }, () => {
    return { files: [], bytes: 0 };
  });
  const bySize = files
    .map((file, index) => {
      return { file, bytes: sizes[index] };
    })
    .sort((first, second) => {
      return second.bytes - first.bytes;
    });

  for (const entry of bySize) {
    const lightest = groups.reduce((least, group) => {
      return group.bytes < least.bytes ? group : least;
    });

    lightest.files.push(entry.file);
    lightest.bytes += entry.bytes;
  }

  return groups.filter((group) => {
    return group.files.length > 0;
  });
}

function readFilesInThread(files) {
  const { Worker } = require("worker_threads");

  return new Promise((resolve, reject) => {
    const worker = new Worker(__filename, {
      workerData: { oneuptimeTailwindFiles: files },
    });

    worker.once("message", resolve);
    worker.once("error", reject);
    worker.once("exit", (code) => {
      if (code !== 0) {
        reject(new Error(`A Tailwind reading thread exited with ${code}.`));
      }
    });
  });
}

/*
 * The candidates and declared classes of some files, read over a few
 * threads when there is enough to read.
 */
async function extractCandidates(files) {
  const sizes = files.map((file) => {
    return fs.statSync(file).size;
  });
  const totalBytes = sizes.reduce((sum, size) => {
    return sum + size;
  }, 0);
  const threads = getThreadCount(totalBytes);

  const results =
    threads === 1
      ? [readFiles(files, createExtractor())]
      : await Promise.all(
          splitBySize(files, sizes, threads).map((group) => {
            return readFilesInThread(group.files);
          }),
        );

  const candidates = new Set();
  const declared = new Set();

  for (const result of results) {
    for (const candidate of result.candidates) {
      candidates.add(candidate);
    }

    for (const declaredClass of result.declared) {
      declared.add(declaredClass);
    }
  }

  return { candidates, declared };
}

/*
 * The classes the stylesheet is compiled for: what the files spell out,
 * what their code declares it builds, and the inert focus ring twins.
 */
function getStylesheetCandidates(read) {
  const all = new Set(read.candidates);

  for (const declaredClass of read.declared) {
    all.add(declaredClass);
  }

  for (const twin of getInertFocusRingTwins(Array.from(all))) {
    all.add(twin);
  }

  return all;
}

/*
 * COMPILING.
 *
 * The candidates are handed to Tailwind as the Play CDN runtime hands it a
 * page's classes: one string, split at its spaces. A candidate never holds a
 * space - the extractor splits at whitespace - so each is read whole, and
 * Tailwind compiles exactly what it would from the files themselves.
 */
const CANDIDATES_EXTENSION = "oneuptimecandidates";

function getCompileConfig(config, candidates) {
  const { withReadingDirection } = require("./Styles/TailwindReadingDirection");

  return withReadingDirection({
    ...config,
    content: {
      files: [
        {
          raw: Array.from(candidates).sort().join(" "),
          extension: CANDIDATES_EXTENSION,
        },
      ],
      extract: {
        [CANDIDATES_EXTENSION]: (content) => {
          return content.split(" ");
        },
      },
    },
  });
}

/*
 * `text` with every run of whitespace outside quotes and escapes made one
 * space, and none at either end. CSS reads any run of whitespace between
 * tokens as one, so this changes no value or selector. (The marketing
 * site's stylesheet is written the same way: Home/Scripts/
 * BuildTailwindCss.ts.)
 */
function collapseCssWhitespace(text) {
  let collapsed = "";
  let quote = null;
  let pendingSpace = false;

  for (let index = 0; index < text.length; index++) {
    const character = text.charAt(index);

    if (quote) {
      collapsed += character;

      if (character === "\\" && index + 1 < text.length) {
        index++;
        collapsed += text.charAt(index);
      } else if (character === quote) {
        quote = null;
      }

      continue;
    }

    if (/\s/.test(character)) {
      pendingSpace = collapsed.length > 0;
      continue;
    }

    if (pendingSpace) {
      collapsed += " ";
      pendingSpace = false;
    }

    // An escaped character, whitespace included, is kept as written.
    if (character === "\\" && index + 1 < text.length) {
      index++;
      collapsed += character + text.charAt(index);
      continue;
    }

    if (character === '"' || character === "'") {
      quote = character;
    }

    collapsed += character;
  }

  return collapsed;
}

/*
 * The stylesheet without comments and without the whitespace between rules
 * and declarations, as compact as the runtime wrote it: some 15% fewer
 * bytes, 8% gzipped. Tailwind's license comment stays.
 */
function minifyCssWhitespace(css, postcss) {
  const root = postcss.parse(css);

  root.walk((node) => {
    if (node.type === "comment") {
      if (!node.text.startsWith("!")) {
        node.remove();
        return;
      }

      node.raws.before = "";
      node.raws.left = "";
      node.raws.right = "";
      return;
    }

    node.raws.before = "";
    node.raws.after = "";

    if (node.type === "decl") {
      node.value = collapseCssWhitespace(node.value);
      delete node.raws.value;
      node.raws.between = ":";

      if (node.important) {
        node.raws.important = "!important";
      }

      return;
    }

    if (node.type === "rule") {
      node.selector = node.selectors
        .map((selector) => {
          return collapseCssWhitespace(selector);
        })
        .join(",");
      node.raws.between = "";
      node.raws.semicolon = false;
      return;
    }

    if (node.type === "atrule") {
      node.params = collapseCssWhitespace(node.params);
      node.raws.afterName = node.params ? " " : "";
      node.raws.between = "";
      node.raws.semicolon = false;
    }
  });

  root.raws.after = "";
  root.raws.semicolon = false;

  return root.toString();
}

async function compileStylesheet(config, candidates) {
  const tailwindcss = loadBuildPackage("tailwindcss");
  const postcss = loadBuildPackage("postcss");
  const autoprefixer = loadBuildPackage("autoprefixer");

  // The browsers are named, so how old caniuse's data is does not matter.
  process.env.BROWSERSLIST_IGNORE_OLD_DATA = "true";

  const result = await postcss([
    tailwindcss(getCompileConfig(config, candidates)),
    autoprefixer({ overrideBrowserslist: RUNTIME_BROWSERS, remove: false }),
  ]).process(TAILWIND_INPUT_CSS, { from: undefined });

  return minifyCssWhitespace(result.css, postcss);
}

/*
 * Writes the stylesheet into the bundle's directory and takes away any
 * other build's, so the directory holds one: a page names the file the
 * server finds there (App/FeatureSet/Frontend/FrontendTailwindStylesheet.ts),
 * and two would leave it nothing to name. The new file is in place before
 * the old one goes.
 */
function writeStylesheet(outdir, css) {
  const fileName = getStylesheetFileName(css);
  const filePath = path.join(outdir, fileName);

  fs.mkdirSync(outdir, { recursive: true });

  if (!fs.existsSync(filePath)) {
    const temporary = `${filePath}.${process.pid}.tmp`;

    fs.writeFileSync(temporary, css);
    fs.renameSync(temporary, filePath);
  }

  for (const name of fs.readdirSync(outdir)) {
    if (name !== fileName && STYLESHEET_FILE_PATTERN.test(name)) {
      fs.rmSync(path.join(outdir, name), { force: true });
    }
  }

  return { fileName, filePath };
}

function kib(bytes) {
  return `${(bytes / 1024).toFixed(1)} KiB`;
}

/*
 * A bundle's stylesheet, from its metafile: read, compiled and written.
 * `tailwind` is what the frontend's esbuild.config.js hands build():
 * { config, views }, its Tailwind config and the directories of its views.
 */
async function buildTailwindStylesheet(data) {
  const startedAt = Date.now();
  const files = [
    ...getContentFiles(data.metafile, data.workingDirectory),
    ...getViewFiles(getViewDirectories(data.tailwind)),
  ];
  const read = await extractCandidates(files);
  const candidates = getStylesheetCandidates(read);
  const css = await compileStylesheet(data.tailwind.config || {}, candidates);
  const written = writeStylesheet(data.outdir, css);
  const zlib = require("zlib");

  return {
    ...written,
    files: files.length,
    bytes: Buffer.byteLength(css),
    gzipBytes: zlib.gzipSync(css, { level: 5 }).length,
    milliseconds: Date.now() - startedAt,
    describe() {
      return `${written.fileName}: ${kib(this.bytes)}, ${kib(this.gzipBytes)} gzipped, from ${files.length} files in ${(this.milliseconds / 1000).toFixed(1)} s`;
    },
  };
}

/*
 * WATCH MODE: an esbuild plugin that writes the stylesheet again after each
 * build. It reads again only the files a build added or a save changed, and
 * keeps every candidate it has read (as Tailwind's own watch mode does): a
 * class taken out of the code stays in the stylesheet until watch restarts.
 * One compile at a time; a build that ends during one is compiled after it.
 */
function createTailwindWatchPlugin(data) {
  const modified = new Map();
  const candidates = new Set();
  const declared = new Set();
  let running = null;
  let pending = null;
  let lastFile = null;

  const readChanged = async (files) => {
    const changed = files.filter((file) => {
      let stat;

      try {
        stat = fs.statSync(file);
      } catch {
        return false;
      }

      const stamp = `${stat.mtimeMs}:${stat.size}`;

      if (modified.get(file) === stamp) {
        return false;
      }

      modified.set(file, stamp);
      return true;
    });

    if (changed.length === 0) {
      return 0;
    }

    const read = await extractCandidates(changed);

    for (const candidate of read.candidates) {
      candidates.add(candidate);
    }

    for (const declaredClass of read.declared) {
      declared.add(declaredClass);
    }

    return changed.length;
  };

  const run = async (metafile) => {
    const startedAt = Date.now();
    const files = [
      ...getContentFiles(metafile, data.workingDirectory),
      ...getViewFiles(getViewDirectories(data.tailwind)),
    ];
    const changed = await readChanged(files);

    if (changed === 0 && lastFile && fs.existsSync(lastFile)) {
      return;
    }

    const css = await compileStylesheet(
      data.tailwind.config || {},
      getStylesheetCandidates({ candidates, declared }),
    );
    const written = writeStylesheet(data.outdir, css);

    lastFile = written.filePath;
    console.log(
      `🎨 ${data.serviceName} stylesheet ${written.fileName} (${changed} files read in ${((Date.now() - startedAt) / 1000).toFixed(1)} s)`,
    );
  };

  const schedule = (metafile) => {
    if (running) {
      pending = metafile;
      return running;
    }

    running = run(metafile)
      .catch((error) => {
        console.error(`❌ ${data.serviceName} stylesheet failed:`, error);
      })
      .finally(() => {
        running = null;

        if (pending) {
          const next = pending;
          pending = null;
          schedule(next);
        }
      });

    return running;
  };

  return {
    name: "oneuptime-tailwind-stylesheet",
    setup(build) {
      build.onEnd((result) => {
        if (result.errors.length > 0 || !result.metafile) {
          return;
        }

        return schedule(result.metafile);
      });
    },
  };
}

// A reading thread: reads its files and posts back what it found.
if (!require("worker_threads").isMainThread) {
  const { parentPort, workerData } = require("worker_threads");

  if (workerData && Array.isArray(workerData.oneuptimeTailwindFiles)) {
    parentPort.postMessage(
      readFiles(workerData.oneuptimeTailwindFiles, createExtractor()),
    );
  }
}

module.exports = {
  TAILWIND_INPUT_CSS,
  RUNTIME_BROWSERS,
  STYLESHEET_FILE_PATTERN,
  DECLARATION_MARKER,
  getStylesheetFileName,
  getContentFiles,
  getViewFiles,
  getViewDirectories,
  COMMON_PARTIALS_DIRECTORY,
  decodeMarkupEntities,
  splitAtTopLevel,
  expandBraces,
  getDeclaredClasses,
  getInertFocusRingTwins,
  readFiles,
  createExtractor,
  extractCandidates,
  getStylesheetCandidates,
  getCompileConfig,
  collapseCssWhitespace,
  minifyCssWhitespace,
  compileStylesheet,
  writeStylesheet,
  buildTailwindStylesheet,
  createTailwindWatchPlugin,
};
