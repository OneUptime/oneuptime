/**
 * Which of a language's words each part of a frontend needs, read from a
 * build of it, so a production build ships each language in parts (#12408).
 *
 * The Dashboard loaded a reader's language as one chunk before its first
 * render: every translation of every page of every product, 2.1-2.7 MB
 * gzipped, of which a first page draws a few thousand. Its production build
 * now ships each language but English, its fallback, as
 *
 *   a core   - every sentence the first load may draw: each one spelled by
 *              the code the entry loads, statically or lazily other than as
 *              an area; each one the code of dataSources spells - the
 *              server's, and the code it shares with the page - which can
 *              reach any page as data (an API answer, a state's default
 *              name) and be looked up there; and each one no code spells,
 *              as it may come from data or be put together while the page
 *              runs. The page loads it before its first render, as it
 *              loaded the whole language.
 *   shards   - every other sentence, each with the areas whose code spells
 *              it. An area is a module the importer (the Dashboard's
 *              src/App.tsx) loads lazily and names, as it wrote the import,
 *              in a withLocaleArea call (src/Utils/LocaleAreas.ts), which
 *              loads the area's shards with its code, so the area's first
 *              frame is in the reader's language.
 *
 * What a part spells is read from the bundle itself, before the build that
 * is written: a first build of the same bundle (planLocaleAreas), with each
 * locale an empty module, whose every chunk is parsed for the strings it
 * holds (getSpelledStrings); esbuild's metafile says which chunks the
 * entry loads and which each area does. The sentences are grouped by the
 * exact set of areas that spell them, as esbuild groups code by the entry
 * points that reach it: a group one area spells, or one smaller than
 * minimumSharedBytes of English that at most maximumCopies areas spell,
 * joins the shard of each of its areas; the other groups smaller than
 * minimumSharedBytes make one shard together, which each of their areas
 * loads; a larger group is a shard of its own, which each of its areas
 * loads.
 *
 * An import of the importer's that is not an area - one it does not name
 * in a withLocaleArea call, or one another module of its chunk imports too,
 * which the metafile cannot tell apart from the importer's - loads its
 * words with the core: an area that would load without its shards reads in
 * English, so the plan never counts on one.
 *
 * esbuild-locales.js ships the parts the plan names. A development build,
 * and watch mode, ship each language whole.
 *
 * The public dashboard's page draws the Dashboard's widgets and little else,
 * and asks for less (the plugin's onlySpelled option, #22102): of each
 * language only the words its own code spells, read from a first build in
 * the same way (planSpelledLocales), before a development build too.
 */

const crypto = require("crypto");
const fs = require("fs");
const path = require("path");
const {
  LOCALE_SHARD_NAMESPACE,
  getLocaleAreasHandle,
  getLocaleSentences,
  getNestedPaths,
  getSentenceOfKey,
  getSpelledLocalesHandle,
} = require("./esbuild-locales");

/*
 * A group of sentences that several areas spell, smaller than this many
 * bytes of English (keys and values, as JSON), joins each of their shards
 * rather than being one of its own: a shard is a request of its own for
 * each area that loads it, and most of the Dashboard's groups are a
 * sentence or two.
 */
const MINIMUM_SHARED_SHARD_BYTES = 4096;

/*
 * A small group (above) that more areas than this spell is not copied into
 * each of their shards: every such group joins one shard, which each of
 * their areas loads (#12563). Copied into every area that spells it, the
 * Dashboard's small groups took its 17 languages' shards to 140.9 MB, with
 * 35.1 MB of brotli and 39.2 MB of gzip beside them, all in the App image.
 * With the groups of more than 8 areas in one shard, they take 99.1 MB,
 * 24.9 MB and 27.5 MB. An area loads 0.74 shards more on average; opening
 * one first brings about 15 KB of brotli more, of words it does not draw,
 * while every area's words together take 1.47 MB of brotli a language, not
 * 2.07 MB.
 */
const MAXIMUM_SHARED_COPIES = 8;

function hasOwn(object, key) {
  return Object.prototype.hasOwnProperty.call(object, key);
}

let acorn;

/**
 * The strings among `wanted` a script spells: as a string, a template's
 * text or a name (a property `{ Save: ... }` the minifier wrote unquoted).
 * The script is parsed, not searched, so a quote inside a regular
 * expression or a comment does not throw the reading out.
 * @param {string} code - A script, as esbuild wrote it
 * @param {Set<string>} wanted
 * @returns {Set<string>}
 */
function getSpelledStrings(code, wanted) {
  acorn = acorn || require("acorn");

  const { string, template, name } = acorn.tokTypes;
  const found = new Set();

  acorn.parse(code, {
    ecmaVersion: "latest",
    sourceType: "module",
    allowHashBang: true,
    onToken: (token) => {
      if (
        (token.type === string ||
          token.type === template ||
          token.type === name) &&
        typeof token.value === "string" &&
        wanted.has(token.value)
      ) {
        found.add(token.value);
      }
    },
  });

  return found;
}

const SOURCE_ESCAPE =
  /\\(?:u\{([0-9a-fA-F]+)\}|u([0-9a-fA-F]{4})|x([0-9a-fA-F]{2})|\r\n|([^]))/g;
const SIMPLE_ESCAPES = {
  n: "\n",
  r: "\r",
  t: "\t",
  b: "\b",
  f: "\f",
  v: "\v",
  0: "\0",
  "\n": "",
  "\r": "",
};

// A literal's text as written, its escapes read.
function readEscapes(written) {
  if (!written.includes("\\")) {
    return written;
  }

  return written.replace(
    SOURCE_ESCAPE,
    (escape, braced, unicode, hex, other) => {
      if (braced || unicode || hex) {
        const code = parseInt(braced || unicode || hex, 16);

        return code <= 0x10ffff ? String.fromCodePoint(code) : "";
      }

      if (other === undefined) {
        return ""; // A line continuation over \r\n.
      }

      return hasOwn(SIMPLE_ESCAPES, other) ? SIMPLE_ESCAPES[other] : other;
    },
  );
}

// A character after which a slash divides: the end of a name, a number or a bracket.
const ENDS_AN_OPERAND = /[\w$)\]}"'`]/;

/**
 * The text of each string a TypeScript or JavaScript source writes whole -
 * in quotes, or in backquotes with nothing put in - escapes read. The
 * source is read as a tokenizer would, but for the strings alone: comments
 * are skipped; a template's substitutions are read as code, to the brace
 * that closes them, so a quote or a backquote in one keeps its place; and a
 * slash is a regular expression's where a name, a number or a closing
 * bracket does not come before it. A string never runs past its line, so a
 * misread one - a regular expression after "return", an apostrophe in JSX
 * text, which is not read - costs a plan no more than a sentence it loads
 * first for nothing, or one it misses on that line.
 * @param {string} source
 * @returns {Array<string>}
 */
function getSourceLiterals(source) {
  const literals = [];
  const length = source.length;
  // The open templates whose substitution the reading is in, each with the braces opened in it.
  const substitutions = [];
  let previous = "";
  let index = 0;

  // Reads a template's text from `index`: to its end ("end") or to a substitution.
  const readTemplateText = () => {
    while (index < length) {
      const character = source[index];

      if (character === "\\") {
        index += 2;
      } else if (character === "`") {
        index++;
        return "end";
      } else if (character === "$" && source[index + 1] === "{") {
        index += 2;
        return "substitution";
      } else {
        index++;
      }
    }

    return "end";
  };

  while (index < length) {
    const character = source[index];
    const next = source[index + 1];

    if (
      character === " " ||
      character === "\n" ||
      character === "\t" ||
      character === "\r"
    ) {
      index++;
    } else if (character === "/" && next === "/") {
      const end = source.indexOf("\n", index);
      index = end === -1 ? length : end;
    } else if (character === "/" && next === "*") {
      const end = source.indexOf("*/", index + 2);
      index = end === -1 ? length : end + 2;
    } else if (character === "`") {
      const start = ++index;

      if (readTemplateText() === "end") {
        literals.push(readEscapes(source.slice(start, index - 1)));
        previous = "`";
      } else {
        substitutions.push({ braces: 0 });
        previous = "{";
      }
    } else if (
      character === "}" &&
      substitutions.length > 0 &&
      substitutions[substitutions.length - 1].braces === 0
    ) {
      // The substitution's end: the template's text goes on.
      substitutions.pop();
      index++;

      if (readTemplateText() === "substitution") {
        substitutions.push({ braces: 0 });
        previous = "{";
      } else {
        previous = "`";
      }
    } else if (character === '"' || character === "'") {
      let end = index + 1;

      while (
        end < length &&
        source[end] !== character &&
        source[end] !== "\n"
      ) {
        end += source[end] === "\\" ? 2 : 1;
      }

      if (source[end] === character) {
        literals.push(readEscapes(source.slice(index + 1, end)));
        index = end + 1;
        previous = character;
      } else {
        // No string after all: read on from the end of its line.
        index = end;
      }
    } else if (character === "/" && !ENDS_AN_OPERAND.test(previous)) {
      // A regular expression: to the slash that closes it, outside a class.
      let end = index + 1;
      let inClass = false;

      while (end < length && source[end] !== "\n") {
        const inside = source[end];

        if (inside === "\\") {
          end += 2;
          continue;
        }

        if (inside === "[") {
          inClass = true;
        } else if (inside === "]") {
          inClass = false;
        } else if (inside === "/" && !inClass) {
          break;
        }

        end++;
      }

      index = end + 1;
      previous = ")";
    } else {
      if (substitutions.length > 0) {
        if (character === "{") {
          substitutions[substitutions.length - 1].braces++;
        } else if (character === "}") {
          substitutions[substitutions.length - 1].braces--;
        }
      }

      previous = character;
      index++;
    }
  }

  return literals;
}

// Directories no build reads: dependencies, outputs, tests and the locales themselves.
const NOT_SOURCES = new Set([
  "node_modules",
  "build",
  "dist",
  "Tests",
  "__tests__",
  "__mocks__",
  "Locales",
]);

/**
 * The sentences the code of `dataSources` spells: each TypeScript source
 * under its directories, but those under `except`, tests and type
 * declarations, read for its literals (getSourceLiterals).
 * @param {Object} dataSources - { directories, except }, absolute paths
 * @param {Set<string>} sentences - The sentences to look for
 * @returns {Set<string>}
 */
function getDataSentences(dataSources, sentences) {
  const { directories, except = [] } = dataSources;
  const excluded = new Set(
    except.map((directory) => {
      return path.resolve(directory);
    }),
  );
  const found = new Set();

  const read = (directory) => {
    const entries = fs
      .readdirSync(directory, { withFileTypes: true })
      .sort((a, b) => {
        return a.name < b.name ? -1 : a.name > b.name ? 1 : 0;
      });

    for (const entry of entries) {
      const full = path.join(directory, entry.name);

      if (
        entry.name.startsWith(".") ||
        NOT_SOURCES.has(entry.name) ||
        excluded.has(full)
      ) {
        continue;
      }

      if (entry.isDirectory()) {
        read(full);
      } else if (
        entry.isFile() &&
        /\.tsx?$/.test(entry.name) &&
        !/\.d\.ts$/.test(entry.name) &&
        !/\.(test|spec)\.tsx?$/.test(entry.name)
      ) {
        for (const literal of getSourceLiterals(
          fs.readFileSync(full, "utf8"),
        )) {
          if (sentences.has(literal)) {
            found.add(literal);
          }
        }
      }
    }
  };

  for (const directory of directories) {
    const resolved = path.resolve(directory);

    if (!fs.existsSync(resolved) || !fs.statSync(resolved).isDirectory()) {
      throw new Error(
        `getDataSentences: ${resolved} is not a directory. Update the areas option of createRuntimeLocalesPlugin.`,
      );
    }

    if (!excluded.has(resolved)) {
      read(resolved);
    }
  }

  return found;
}

// A shard's name from its area's specifier: "./Routes/IncidentsRoutes" is "IncidentsRoutes".
function shardNameOf(area) {
  const last = area.split("/").pop() || "";

  return last.replace(/[^A-Za-z0-9_-]+/g, "-") || "area";
}

/**
 * The plan of a language's parts (esbuild-locales.js), from a build of the
 * bundle: its metafile, and the text of each script it wrote.
 * @param {Object} options
 * @param {Object} options.metafile - esbuild's metafile of the build
 * @param {Function} options.readOutput - The text of a script the build wrote, by its path in the metafile
 * @param {string} options.entryPoint - The entry point, as the metafile names it ("src/Index.tsx")
 * @param {string} options.importer - The module whose dynamic imports load the areas, as the metafile names it ("src/App.tsx")
 * @param {Object} options.fallback - The parsed fallback locale file
 * @param {number} [options.minimumSharedBytes] - The English a shared group needs to be a shard of its own
 * @param {number} [options.maximumCopies] - How many areas' shards a group under minimumSharedBytes may be copied into; such a group that more areas spell joins the one shard of them all
 * @param {Set<string>} [options.dataSentences] - Sentences that can reach any page as data (getDataSentences), which load first
 * @returns {Object} The plan, with coreSentences (how many load first), dataSentences (how many of those load first only as data) and skipped (each import of the importer's that is not an area, and why)
 */
function getLocaleAreaPlan(options) {
  const {
    metafile,
    readOutput,
    entryPoint,
    importer,
    fallback,
    minimumSharedBytes = MINIMUM_SHARED_SHARD_BYTES,
    maximumCopies = MAXIMUM_SHARED_COPIES,
    dataSentences = new Set(),
  } = options || {};
  const outputs = (metafile && metafile.outputs) || {};
  const inputs = (metafile && metafile.inputs) || {};
  // Each entry point's script: a stylesheet it imports is an output of the same entry point.
  const outputOfEntry = new Map();

  for (const name of Object.keys(outputs)) {
    if (outputs[name].entryPoint && name.endsWith(".js")) {
      outputOfEntry.set(outputs[name].entryPoint, name);
    }
  }

  const entryOutput = outputOfEntry.get(entryPoint);

  if (!entryOutput) {
    throw new Error(
      `getLocaleAreaPlan: no output was built from ${entryPoint}.`,
    );
  }

  const importerOutput = Object.keys(outputs).find((name) => {
    return hasOwn(outputs[name].inputs || {}, importer);
  });

  if (!importerOutput || !inputs[importer]) {
    throw new Error(
      `getLocaleAreaPlan: ${importer} is not in the build. Has it moved? Update the areas option of createRuntimeLocalesPlugin.`,
    );
  }

  // The importer's dynamic imports, each named as it wrote it.
  const candidates = [];

  for (const record of inputs[importer].imports || []) {
    const output = outputOfEntry.get(record.path);

    if (record.kind === "dynamic-import" && record.original && output) {
      candidates.push({
        area: record.original,
        module: record.path,
        output: output,
      });
    }
  }

  const sentences = getLocaleSentences(fallback);
  const wanted = new Set(sentences);

  for (const candidate of candidates) {
    wanted.add(candidate.area);
  }

  const spelled = new Map();

  for (const name of Object.keys(outputs)) {
    if (!name.endsWith(".js")) {
      continue;
    }

    const code = readOutput(name);

    if (typeof code !== "string") {
      throw new Error(`getLocaleAreaPlan: the build wrote no ${name}.`);
    }

    spelled.set(name, getSpelledStrings(code, wanted));
  }

  /*
   * In the metafile an import reads as its chunk's, not its module's: an
   * area another module of the importer's chunk imports too is one the
   * plan cannot tell apart from the importer's own.
   */
  const importedBesideImporter = new Set();

  for (const name of Object.keys(outputs[importerOutput].inputs)) {
    if (name === importer || !inputs[name]) {
      continue;
    }

    for (const record of inputs[name].imports || []) {
      if (record.kind === "dynamic-import") {
        importedBesideImporter.add(record.path);
      }
    }
  }

  const importerSpells = spelled.get(importerOutput) || new Set();
  const skipped = [];
  const unsplit = new Set();

  for (const candidate of candidates) {
    let reason = null;

    if (!importerSpells.has(candidate.area)) {
      reason = `${importer} does not load it with its words (withLocaleArea)`;
    } else if (importedBesideImporter.has(candidate.module)) {
      reason = `another module of ${importer}'s chunk imports ${candidate.module} too`;
    }

    if (reason) {
      skipped.push({ area: candidate.area, reason: reason });
      unsplit.add(candidate.output);
    }
  }

  const areas = [];
  const named = new Set();

  for (const candidate of candidates) {
    if (unsplit.has(candidate.output) || named.has(candidate.area)) {
      if (
        unsplit.has(candidate.output) &&
        !skipped.some((entry) => {
          return entry.area === candidate.area;
        })
      ) {
        skipped.push({
          area: candidate.area,
          reason: `${importer} also loads ${candidate.module} without its words`,
        });
      }

      continue;
    }

    named.add(candidate.area);
    areas.push(candidate);
  }

  const boundaries = new Set(
    areas.map((area) => {
      return area.output;
    }),
  );

  // Every output a start loads, now or lazily, short of another area.
  const regionOf = (start) => {
    const seen = new Set();
    const waiting = [start];

    while (waiting.length > 0) {
      const name = waiting.pop();

      if (seen.has(name)) {
        continue;
      }

      seen.add(name);

      for (const record of outputs[name].imports || []) {
        if (
          !outputs[record.path] ||
          (record.kind !== "import-statement" &&
            record.kind !== "dynamic-import")
        ) {
          continue;
        }

        if (
          record.kind === "dynamic-import" &&
          name === importerOutput &&
          boundaries.has(record.path)
        ) {
          continue;
        }

        waiting.push(record.path);
      }
    }

    return seen;
  };

  const sentencesIn = (names) => {
    const found = new Set();

    for (const name of names) {
      for (const text of spelled.get(name) || []) {
        if (sentences.has(text)) {
          found.add(text);
        }
      }
    }

    return found;
  };

  const core = sentencesIn(regionOf(entryOutput));
  const anywhere = sentencesIn(spelled.keys());

  for (const sentence of sentences) {
    if (!anywhere.has(sentence)) {
      core.add(sentence);
    }
  }

  // What can reach any page as data, wherever the page's own code spells it.
  let asData = 0;

  for (const sentence of dataSentences) {
    if (sentences.has(sentence) && !core.has(sentence)) {
      core.add(sentence);
      asData++;
    }
  }

  // The areas that spell each sentence outside the core, by index.
  const spellers = new Map();

  areas.forEach((area, index) => {
    for (const sentence of sentencesIn(regionOf(area.output))) {
      if (core.has(sentence)) {
        continue;
      }

      if (!spellers.has(sentence)) {
        spellers.set(sentence, []);
      }

      spellers.get(sentence).push(index);
    }
  });

  // Whatever no region spells - which a bundle should not hold - loads first.
  for (const sentence of anywhere) {
    if (!core.has(sentence) && !spellers.has(sentence)) {
      core.add(sentence);
    }
  }

  // Each sentence's English, its plural forms with it, as JSON.
  const bytesOf = new Map();

  for (const key of Object.keys(fallback)) {
    if (typeof fallback[key] === "string") {
      const sentence = getSentenceOfKey(key, sentences);

      bytesOf.set(
        sentence,
        (bytesOf.get(sentence) || 0) +
          Buffer.byteLength(JSON.stringify(key)) +
          Buffer.byteLength(JSON.stringify(fallback[key])) +
          2,
      );
    }
  }

  const groups = new Map();

  for (const [sentence, users] of spellers) {
    const key = users.join(",");

    if (!groups.has(key)) {
      groups.set(key, []);
    }

    groups.get(key).push(sentence);
  }

  const own = areas.map(() => {
    return [];
  });
  const shared = [];
  // The small groups more than maximumCopies areas spell, and those areas.
  const widelyShared = { users: new Set(), sentences: [] };

  for (const key of Array.from(groups.keys()).sort()) {
    const users = key.split(",").map(Number);
    const group = groups.get(key);
    const bytes = group.reduce((sum, sentence) => {
      return sum + (bytesOf.get(sentence) || 0);
    }, 0);

    if (
      users.length === 1 ||
      (bytes < minimumSharedBytes && users.length <= maximumCopies)
    ) {
      for (const user of users) {
        own[user].push(...group);
      }
    } else if (bytes < minimumSharedBytes) {
      for (const user of users) {
        widelyShared.users.add(user);
      }

      widelyShared.sentences.push(...group);
    } else {
      shared.push({ users: users, sentences: group });
    }
  }

  const names = new Set();
  const uniqueName = (name) => {
    let unique = name;

    for (let count = 2; names.has(unique); count++) {
      unique = `${name}-${count}`;
    }

    names.add(unique);

    return unique;
  };
  const shards = [];

  areas.forEach((area, index) => {
    if (own[index].length > 0) {
      shards.push({
        name: uniqueName(shardNameOf(area.area)),
        areas: [area.area],
        sentences: own[index].sort(),
      });
    }
  });

  shared.forEach((group, index) => {
    shards.push({
      name: uniqueName(`shared-${index + 1}`),
      areas: group.users.map((user) => {
        return areas[user].area;
      }),
      sentences: group.sentences.sort(),
    });
  });

  if (widelyShared.sentences.length > 0) {
    shards.push({
      name: uniqueName("shared-widely"),
      areas: Array.from(widelyShared.users)
        .sort((a, b) => {
          return a - b;
        })
        .map((user) => {
          return areas[user].area;
        }),
      sentences: widelyShared.sentences.sort(),
    });
  }

  const shardsOfSentence = new Map();
  const shardsOfArea = new Map(
    areas.map((area) => {
      return [area.area, []];
    }),
  );

  shards.forEach((shard, index) => {
    for (const sentence of shard.sentences) {
      if (!shardsOfSentence.has(sentence)) {
        shardsOfSentence.set(sentence, []);
      }

      shardsOfSentence.get(sentence).push(index);
    }

    for (const area of shard.areas) {
      shardsOfArea.get(area).push(index);
    }
  });

  return {
    areas: areas.map((area) => {
      return area.area;
    }),
    skipped: skipped,
    shards: shards,
    sentences: sentences,
    shardsOfSentence: shardsOfSentence,
    shardsOfArea: shardsOfArea,
    coreSentences: core.size,
    dataSentences: asData,
    digest: crypto
      .createHash("sha1")
      .update(
        JSON.stringify(
          shards.map((shard) => {
            return [shard.name, shard.areas, shard.sentences];
          }),
        ),
      )
      .digest("hex"),
  };
}

// A path as esbuild's metafile names it: relative to the working directory, with forward slashes.
function toMetafilePath(workingDirectory, file) {
  return path.relative(workingDirectory, file).split(path.sep).join("/");
}

/**
 * Builds a bundle once without writing it, each locale empty
 * (handle.analyze()), and hands what it came to to `plan`, which plans what
 * the build that follows ships of each language and tells the plugin.
 * @param {Object} esbuild - The esbuild module
 * @param {Object} config - The build's options, as build() passes them to esbuild
 * @param {Object} handle - The locales plugin's handle
 * @param {Function} plan - Given { metafile, written, fallback }: the build's metafile, each file it wrote by its path in it, and the parsed fallback locale file
 * @returns {Promise<Object>} What `plan` returns
 */
async function planFromFirstBuild(esbuild, config, handle, plan) {
  const workingDirectory = config.absWorkingDir || process.cwd();

  handle.analyze();

  try {
    const analysis = await esbuild.build({
      ...config,
      write: false,
      metafile: true,
      // The build that follows reports what this one would.
      logLevel: "error",
    });
    const written = new Map();

    for (const file of analysis.outputFiles || []) {
      written.set(toMetafilePath(workingDirectory, file.path), file);
    }

    return plan({
      metafile: analysis.metafile,
      written: written,
      fallback: handle.readFallback(),
    });
  } catch (error) {
    // Never left shipping empty locales.
    handle.whole();
    throw error;
  }
}

/**
 * Plans a build's languages by area, for the locales plugin that asks
 * (createRuntimeLocalesPlugin's areas option): builds the bundle once
 * without writing it, each locale empty, reads its plan from that, and
 * hands the plan to the plugin, so the build of `config` that follows
 * ships each language in parts. Resolves with the plan; with null when no
 * plugin asks.
 * @param {Object} esbuild - The esbuild module
 * @param {Object} config - The build's options, as build() passes them to esbuild
 * @returns {Promise<Object|null>}
 */
async function planLocaleAreas(esbuild, config) {
  const handles = (config.plugins || [])
    .map(getLocaleAreasHandle)
    .filter(Boolean);

  if (handles.length === 0) {
    return null;
  }

  if (handles.length > 1) {
    throw new Error(
      "planLocaleAreas: more than one locales plugin of the build asks for areas.",
    );
  }

  const handle = handles[0];
  const workingDirectory = config.absWorkingDir || process.cwd();
  const entryPoints = Array.isArray(config.entryPoints)
    ? config.entryPoints
    : [];

  if (entryPoints.length !== 1 || typeof entryPoints[0] !== "string") {
    throw new Error(
      "planLocaleAreas: the build needs one entry point, named by its path.",
    );
  }

  return planFromFirstBuild(
    esbuild,
    config,
    handle,
    ({ metafile, written, fallback }) => {
      const plan = getLocaleAreaPlan({
        metafile: metafile,
        readOutput: (name) => {
          return written.has(name) ? written.get(name).text : undefined;
        },
        entryPoint: toMetafilePath(
          workingDirectory,
          path.resolve(workingDirectory, entryPoints[0]),
        ),
        importer: toMetafilePath(workingDirectory, handle.importer),
        fallback: fallback,
        minimumSharedBytes: handle.minimumSharedBytes,
        dataSentences: handle.dataSources
          ? getDataSentences(handle.dataSources, getLocaleSentences(fallback))
          : undefined,
      });

      handle.split(plan);

      return plan;
    },
  );
}

/**
 * Plans what a build ships of each language when its locales plugin asks for
 * only the words the build's code spells (createRuntimeLocalesPlugin's
 * onlySpelled option, #22102): each sentence of the fallback, and each path
 * into its nested entries, that a script of the first build spells - built
 * without the modules the option excepts. Hands the plan to the plugin.
 * Resolves with the plan; with null when no plugin asks.
 * @param {Object} esbuild - The esbuild module
 * @param {Object} config - The build's options, as build() passes them to esbuild
 * @returns {Promise<Object|null>}
 */
async function planSpelledLocales(esbuild, config) {
  const handles = (config.plugins || [])
    .map(getSpelledLocalesHandle)
    .filter(Boolean);

  if (handles.length === 0) {
    return null;
  }

  if (handles.length > 1) {
    throw new Error(
      "planSpelledLocales: more than one locales plugin of the build asks for the words its code spells.",
    );
  }

  const handle = handles[0];

  return planFromFirstBuild(
    esbuild,
    // As a production build reads it, whichever build follows: no source maps to read through.
    { ...config, minify: true, sourcemap: false },
    handle,
    ({ written, fallback }) => {
      const sentences = getLocaleSentences(fallback);
      const words = new Set([...sentences, ...getNestedPaths(fallback)]);
      const spelled = new Set();

      for (const [name, file] of written) {
        if (name.endsWith(".js")) {
          for (const word of getSpelledStrings(file.text, words)) {
            spelled.add(word);
          }
        }
      }

      const plan = {
        sentences: sentences,
        spelled: spelled,
        digest: crypto
          .createHash("sha1")
          .update(JSON.stringify(Array.from(spelled).sort()))
          .digest("hex"),
      };

      handle.keepSpelled(plan);

      return plan;
    },
  );
}

/*
 * The files a build wrote its languages' shards to, by absolute path, as
 * its metafile names the modules of LOCALE_SHARD_NAMESPACE: not the cores.
 */
function getLocaleShardFiles(metafile, workingDirectory) {
  return Object.keys(metafile.outputs)
    .filter((name) => {
      return (metafile.outputs[name].entryPoint || "").startsWith(
        `${LOCALE_SHARD_NAMESPACE}:`,
      );
    })
    .map((name) => {
      return path.resolve(workingDirectory, name);
    })
    .sort();
}

/*
 * What a build says of its plan: "30,542 of 68,353 sentences load first
 * (5,846 as data the server can send), the rest in 163 shards for 73 areas",
 * then each import that loads its words with them, and why.
 */
function describeLocaleAreaPlan(plan) {
  const lines = [
    `${plan.coreSentences.toLocaleString("en-US")} of ${plan.sentences.size.toLocaleString("en-US")} sentences load first (${plan.dataSentences.toLocaleString("en-US")} as data the server can send), the rest in ${plan.shards.length} shards for ${plan.areas.length} areas`,
  ];

  for (const entry of plan.skipped) {
    lines.push(`${entry.area} loads its words with them: ${entry.reason}`);
  }

  return lines.join("; ");
}

/*
 * What a build says of a plan of planSpelledLocales: "3,669 of 67,793
 * sentences, the ones its code spells".
 */
function describeSpelledPlan(plan) {
  return `${plan.spelled.size.toLocaleString("en-US")} of ${plan.sentences.size.toLocaleString("en-US")} sentences, the ones its code spells`;
}

module.exports = {
  MINIMUM_SHARED_SHARD_BYTES,
  MAXIMUM_SHARED_COPIES,
  getSpelledStrings,
  getSourceLiterals,
  getDataSentences,
  getLocaleAreaPlan,
  planLocaleAreas,
  planSpelledLocales,
  getLocaleShardFiles,
  describeLocaleAreaPlan,
  describeSpelledPlan,
};
