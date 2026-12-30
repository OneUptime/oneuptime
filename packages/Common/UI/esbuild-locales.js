/**
 * Locale files as the browser needs them, for a frontend whose i18next falls
 * back to one statically bundled language (the Dashboard: English).
 *
 * The Dashboard's locale files hold every key, so its translation tooling can
 * track what is left to translate (packages/App/FeatureSet/Dashboard/src/
 * Locales/README.md). Most of those entries change nothing a reader sees:
 *
 *   en.json maps nearly every key to itself ("Save": "Save"). A string is
 *   looked up by its English text with that text as the default value, so a
 *   missing entry renders the same English. en.json is in the entry chunk,
 *   which every page load downloads.
 *
 *   Every other locale holds the English text as a placeholder for each key
 *   it has not translated yet. i18next falls back to English for a missing
 *   key, and English is always loaded, so a missing entry renders the same
 *   English as the placeholder.
 *
 *   A count-dependent sentence keeps its English "one" form under its key
 *   plus "_one" ("{{count}} monitors_one": "{{count}} monitor"). The code
 *   hands that sentence to the lookup itself (translatePlural in
 *   Common/UI/Utils/TranslateTemplate.ts), which reads an English "_one"
 *   entry as no translation at all - so English readers never need them.
 *   Another language reads its own "_one" form for the counts its plural
 *   rules call "one", and falls back to the English entry while it has not
 *   translated it.
 *
 * This plugin ships each locale without those entries. The source files are
 * read as they are: only the bundle changes. What is kept:
 *
 *   en.json  - nested keys (read with t("navbar.items.formsTitle"), whose key
 *              is not the text) and any other entry whose value differs from
 *              its key, except the plural "_one" forms. So the entry chunk
 *              does not grow with every count-dependent sentence.
 *   others   - every string that differs from the fallback's string at the
 *              same place: the translations. A language whose plural rules
 *              have a "one" form also ships every "_one" form - its own, or
 *              the English one it would have fallen back to - since en.json
 *              no longer carries them; one without (Japanese, Korean,
 *              Chinese) never reads them.
 *
 * A "_one" form the language words exactly as English does on purpose -
 * French "{{count}} signal" beside its "{{count}} signaux" - reads like an
 * English placeholder, which the lookup reads as English: at 0, which French
 * counts as one, "0 signals". The language's same-as-English list (the
 * Dashboard's i18n/Progress/<code>.json, and i18n/SameAsEnglish.json for
 * every language) says it is not one, so such a form ships with a mark: its
 * key plus SAME_AS_ENGLISH_MARK, holding the same text, which the lookup
 * reads as the language's own wording (SAME_AS_ENGLISH_MARK in
 * Common/Types/Translator.ts). The page never reads the lists themselves.
 *
 * A frontend that bundles every locale whole passes shipsWholeLocales: each
 * locale then ships every entry its file holds, and the build only adds the
 * marks (getMarkedLocale). The trimmed copies are safe only where every
 * lookup has been shown to read the same from them as from the full files,
 * which Tests/App/Dashboard/DashboardRuntimeLocales does for the Dashboard
 * and Tests/App/AdminDashboard/AdminRuntimeLocales for the Admin Dashboard.
 * Both ship trimmed copies, English in the entry chunk and every other
 * language a lazy chunk of its own; no frontend ships whole locales today.
 *
 * CommonJS, like esbuild-config.js: the frontends' esbuild.config.js files
 * are plain node scripts. Types for TypeScript callers are in
 * esbuild-locales.d.ts.
 */

const crypto = require("crypto");
const fs = require("fs");
const path = require("path");
const vm = require("vm");

const RUNTIME_LOCALES_PLUGIN_NAME = "runtime-locales";

const PLURAL_ONE_SUFFIX = "_one";

/*
 * The suffix of a "_one" form's mark: the language words that form as
 * English does on purpose. Common/Types/Translator.ts reads it under the
 * same name.
 */
const SAME_AS_ENGLISH_MARK = "_sameAsEnglish";

/**
 * A JSON object of translations (and not an array or null).
 * @param {unknown} node
 * @returns {boolean}
 */
function isLocaleTree(node) {
  return typeof node === "object" && node !== null && !Array.isArray(node);
}

function hasOwn(tree, key) {
  return Object.prototype.hasOwnProperty.call(tree, key);
}

/**
 * The fallback locale without its flat entries whose value is their own key.
 * Nested objects are kept whole: t("navbar.items.formsTitle") would answer a
 * missing entry with the key, not the text.
 * @param {Object} tree - The parsed fallback locale file
 * @returns {Object} A new object; the input is not changed
 */
function withoutIdentityEntries(tree) {
  const result = {};

  for (const key of Object.keys(tree)) {
    const value = tree[key];

    if (typeof value === "string" && value === key) {
      continue;
    }

    result[key] = value;
  }

  return result;
}

/**
 * A locale without the strings that read exactly as the fallback's string at
 * the same place, at any depth. A nested object left empty is dropped too.
 * Anything the fallback does not have, or has in another shape, is kept.
 * @param {Object} locale - The parsed locale file
 * @param {Object|undefined} fallback - The parsed fallback locale file
 * @returns {Object} A new object; neither input is changed
 */
function withoutFallbackEntries(locale, fallback) {
  const result = {};

  for (const key of Object.keys(locale)) {
    const value = locale[key];
    const fallbackValue =
      isLocaleTree(fallback) && hasOwn(fallback, key)
        ? fallback[key]
        : undefined;

    if (isLocaleTree(value)) {
      const nested = withoutFallbackEntries(
        value,
        isLocaleTree(fallbackValue) ? fallbackValue : undefined,
      );

      if (Object.keys(nested).length > 0) {
        result[key] = nested;
      }

      continue;
    }

    if (typeof value === "string" && value === fallbackValue) {
      continue;
    }

    result[key] = value;
  }

  return result;
}

/**
 * The flat keys of a locale that hold the "one" form of a count-dependent
 * sentence: "<key>_one" beside "<key>", which holds the general form (a
 * PluralTemplate, Common/UI/Utils/TranslateTemplate.ts).
 * @param {Object} tree - A parsed locale file
 * @returns {Array<string>} The keys, in the file's order
 */
function getPluralOneFormKeys(tree) {
  return Object.keys(tree).filter((key) => {
    return (
      key.endsWith(PLURAL_ONE_SUFFIX) &&
      typeof tree[key] === "string" &&
      typeof tree[key.slice(0, -PLURAL_ONE_SUFFIX.length)] === "string"
    );
  });
}

/**
 * Whether a language reads "_one" forms at all: its plural rules have a "one"
 * category, as Intl.PluralRules - which the lookup picks a form with - says.
 * Japanese, Korean and Chinese have none.
 * @param {string} language - A language code, e.g. "de"
 * @returns {boolean} True as well when Intl cannot tell
 */
function usesPluralOneForm(language) {
  try {
    return new Intl.PluralRules(language)
      .resolvedOptions()
      .pluralCategories.includes("one");
  } catch {
    return true;
  }
}

/**
 * The marks of the "_one" forms a language words exactly as the fallback
 * does on purpose: each one that reads as the fallback's form for its key,
 * and whose text the language's same-as-English list names, under its key
 * plus SAME_AS_ENGLISH_MARK, holding that same text. In the locale's order;
 * none for a language without a "one" form, which never reads them.
 * @param {Object} options
 * @param {string} options.language - The locale's code, e.g. "fr"
 * @param {Object} options.locale - The parsed locale file
 * @param {Object} options.fallback - The parsed fallback locale file
 * @param {Array<string>} [options.sameAsEnglish] - The fallback's texts the language holds as they are, on purpose
 * @returns {Object} A new object of marks; neither input is changed
 */
function getSameAsEnglishMarks(options) {
  const { language, locale, fallback, sameAsEnglish } = options || {};
  const marks = {};

  if (
    !Array.isArray(sameAsEnglish) ||
    sameAsEnglish.length === 0 ||
    !isLocaleTree(locale) ||
    !isLocaleTree(fallback) ||
    !usesPluralOneForm(language)
  ) {
    return marks;
  }

  const kept = new Set(sameAsEnglish);
  const isOneForm = new Set(getPluralOneFormKeys(fallback));

  for (const key of Object.keys(locale)) {
    const value = locale[key];

    if (
      isOneForm.has(key) &&
      typeof value === "string" &&
      value === fallback[key] &&
      kept.has(value)
    ) {
      marks[`${key}${SAME_AS_ENGLISH_MARK}`] = value;
    }
  }

  return marks;
}

/**
 * The copy of one locale that is bundled.
 * @param {Object} options
 * @param {string} options.language - The locale's code, e.g. "de"
 * @param {string} options.fallbackLanguage - The language i18next falls back to, e.g. "en"
 * @param {Object} options.locale - The parsed locale file
 * @param {Object} [options.fallback] - The parsed fallback locale file; required unless language is the fallback
 * @param {Array<string>} [options.sameAsEnglish] - The fallback's texts the language holds as they are, on purpose (its same-as-English list)
 * @returns {Object}
 */
function getRuntimeLocale(options) {
  const { language, fallbackLanguage, locale, fallback, sameAsEnglish } =
    options || {};

  if (!isLocaleTree(locale)) {
    throw new Error(
      `getRuntimeLocale: the ${language} locale is not a JSON object.`,
    );
  }

  if (language === fallbackLanguage) {
    /*
     * The "_one" forms go too: a reader of the fallback language is never
     * shown one - the code hands the lookup the same sentence - and the
     * other languages ship the ones they read (below).
     */
    const shipped = withoutIdentityEntries(locale);

    for (const key of getPluralOneFormKeys(locale)) {
      delete shipped[key];
    }

    return shipped;
  }

  if (!isLocaleTree(fallback)) {
    throw new Error(
      `getRuntimeLocale: the ${fallbackLanguage} locale is needed to ship ${language}.`,
    );
  }

  const shipped = withoutFallbackEntries(locale, fallback);

  if (!usesPluralOneForm(language)) {
    return shipped;
  }

  /*
   * The fallback ships without its "_one" forms, so this language ships every
   * one it reads: its translation, or the fallback's sentence where it has
   * none - what the lookup would have fallen back to from the full files. In
   * the locale's order, then any the locale lacks in the fallback's. A form
   * the language words as the fallback does on purpose ships with its mark
   * right after it.
   */
  const oneForms = getPluralOneFormKeys(fallback);
  const isOneForm = new Set(oneForms);
  const marks = getSameAsEnglishMarks({
    language: language,
    locale: locale,
    fallback: fallback,
    sameAsEnglish: sameAsEnglish,
  });
  const result = {};

  for (const key of Object.keys(locale)) {
    if (isOneForm.has(key) && typeof locale[key] === "string") {
      result[key] = locale[key];

      const mark = `${key}${SAME_AS_ENGLISH_MARK}`;

      if (hasOwn(marks, mark)) {
        result[mark] = marks[mark];
      }
    } else if (hasOwn(shipped, key)) {
      result[key] = shipped[key];
    }
  }

  for (const key of oneForms) {
    if (!hasOwn(result, key)) {
      result[key] = fallback[key];
    }
  }

  return result;
}

/**
 * The copy of one locale that is bundled whole: every entry its file holds,
 * in its order, and right after each "_one" form the language words exactly
 * as the fallback does on purpose, that form's mark (getSameAsEnglishMarks).
 * The fallback language ships as its file holds it. For a frontend that
 * bundles its locales whole (shipsWholeLocales): only the marks are added.
 * @param {Object} options
 * @param {string} options.language - The locale's code, e.g. "pt"
 * @param {string} options.fallbackLanguage - The language i18next falls back to, e.g. "en"
 * @param {Object} options.locale - The parsed locale file
 * @param {Object} [options.fallback] - The parsed fallback locale file; required unless language is the fallback
 * @param {Array<string>} [options.sameAsEnglish] - The fallback's texts the language holds as they are, on purpose (its same-as-English list)
 * @returns {Object} A new object; neither input is changed
 */
function getMarkedLocale(options) {
  const { language, fallbackLanguage, locale, fallback, sameAsEnglish } =
    options || {};

  if (!isLocaleTree(locale)) {
    throw new Error(
      `getMarkedLocale: the ${language} locale is not a JSON object.`,
    );
  }

  if (language === fallbackLanguage) {
    return { ...locale };
  }

  if (!isLocaleTree(fallback)) {
    throw new Error(
      `getMarkedLocale: the ${fallbackLanguage} locale is needed to mark ${language}.`,
    );
  }

  const marks = getSameAsEnglishMarks({
    language: language,
    locale: locale,
    fallback: fallback,
    sameAsEnglish: sameAsEnglish,
  });
  const result = {};

  for (const key of Object.keys(locale)) {
    result[key] = locale[key];

    const mark = `${key}${SAME_AS_ENGLISH_MARK}`;

    if (hasOwn(marks, mark)) {
      result[mark] = marks[mark];
    }
  }

  return result;
}

function parseJsonText(text, filePath) {
  try {
    return JSON.parse(text);
  } catch (error) {
    throw new Error(
      `${filePath} is not valid JSON (${error.message}). A merge conflict left in it?`,
    );
  }
}

function parseLocaleText(text, filePath) {
  const parsed = parseJsonText(text, filePath);

  if (!isLocaleTree(parsed)) {
    throw new Error(`${filePath} must hold a JSON object of translations.`);
  }

  return parsed;
}

function digestOf(text) {
  return crypto.createHash("sha1").update(text).digest("base64");
}

/*
 * A same-as-English list as the translation tooling writes it: a JSON array
 * of the fallback's texts (the Dashboard's i18n/SameAsEnglish.json).
 */
function parseSameAsEnglishList(text, filePath) {
  const parsed = parseJsonText(text, filePath);

  if (!Array.isArray(parsed)) {
    throw new Error(`${filePath} must hold a JSON array of strings.`);
  }

  return parsed.map(String);
}

/*
 * A language's progress file as the translation tooling writes it: a JSON
 * object whose "sameAsEnglish" array lists the fallback's texts the language
 * holds as they are (the Dashboard's i18n/Progress/<code>.json).
 */
function parseProgressList(text, filePath) {
  const parsed = parseJsonText(text, filePath);

  if (!isLocaleTree(parsed)) {
    throw new Error(`${filePath} must hold a JSON object.`);
  }

  return Array.isArray(parsed.sameAsEnglish)
    ? parsed.sameAsEnglish.map(String)
    : [];
}

function assertNonEmptyString(value, name) {
  if (typeof value !== "string" || value.trim() === "") {
    throw new Error(`createRuntimeLocalesPlugin: "${name}" is required.`);
  }
}

function assertAbsolutePath(value, name) {
  if (!path.isAbsolute(value)) {
    throw new Error(
      `createRuntimeLocalesPlugin: "${name}" must be absolute (got "${value}").`,
    );
  }
}

function assertOptionalBoolean(value, name) {
  if (value !== undefined && typeof value !== "boolean") {
    throw new Error(
      `createRuntimeLocalesPlugin: "${name}" must be true or false when given.`,
    );
  }
}

function assertOptionalAbsolutePath(value, name) {
  if (value === undefined) {
    return;
  }

  if (typeof value !== "string" || value.trim() === "") {
    throw new Error(
      `createRuntimeLocalesPlugin: "${name}" must be a path when given.`,
    );
  }

  assertAbsolutePath(value, name);
}

/*
 * A LANGUAGE'S WORDS, SET AS IT SETS A LINE, ONCE (#12409).
 *
 * A page draws a language's words with a no-break space where a line may
 * not break: between a number and its unit, and beside French's marks
 * (Common/Types/NoBreakSpaces.ts). The Dashboard and the Admin Dashboard
 * set every word of a language as i18next loaded it, the same for every
 * reader, on the main thread: for each of the Dashboard's language cores,
 * 35 to 70 ms of a server's core in Node before the first render, and
 * more on a phone; then again for each area's shards. With
 * setsNoBreakSpaces the build sets them instead, once, with that same
 * module compiled for this process (getNoBreakSpacesSetter): every
 * language but the fallback, against the fallback as it ships, as the
 * page set them. The language's module says so
 * (NO_BREAK_SPACES_SET_EXPORT), and the page sets only words whose module
 * does not: a test's import of the locale file.
 */
const NO_BREAK_SPACES_SOURCE = path.join(
  __dirname,
  "..",
  "Types",
  "NoBreakSpaces.ts",
);

// The export a language's module says its words are set under.
const NO_BREAK_SPACES_SET_EXPORT = "noBreakSpacesSet";

// Each module getNoBreakSpacesSetter compiled, by its path.
const compiledSetters = new Map();

function digestOfFiles(files) {
  const hash = crypto.createHash("sha1");

  for (const file of files) {
    hash.update(`${file}\u0000`);
    hash.update(fs.existsSync(file) ? fs.readFileSync(file) : "");
    hash.update("\u0000");
  }

  return hash.digest("base64");
}

/**
 * The withNoBreakSpacesInLocale a module exports (NO_BREAK_SPACES_SOURCE),
 * compiled for this process by esbuild with what it imports, and the files
 * it was compiled from, with their digest. Compiled once, and again when
 * one of those files changes, as in watch mode.
 * @param {Object} [options]
 * @param {Object} [options.esbuild] - The esbuild to compile with: the plugin's build's own; else this package's
 * @param {string} [options.source] - The module, by its absolute path
 * @returns {{withNoBreakSpacesInLocale: Function, files: Array<string>, digest: string}}
 */
function getNoBreakSpacesSetter(options) {
  const source = (options && options.source) || NO_BREAK_SPACES_SOURCE;
  const compiled = compiledSetters.get(source);

  if (compiled && digestOfFiles(compiled.files) === compiled.digest) {
    return compiled;
  }

  // Required here: a build that sets no language's words compiles nothing.
  const esbuild = (options && options.esbuild) || require("esbuild");
  const directory = path.dirname(source);
  const result = esbuild.buildSync({
    entryPoints: [source],
    absWorkingDir: directory,
    bundle: true,
    write: false,
    metafile: true,
    format: "cjs",
    platform: "node",
    logLevel: "silent",
  });
  const files = Object.keys(result.metafile.inputs)
    .map((input) => {
      return path.resolve(directory, input);
    })
    .sort();
  const loaded = { exports: {} };

  vm.runInThisContext(
    `(function (exports, module, require) {\n${result.outputFiles[0].text}\n})`,
    { filename: source },
  )(loaded.exports, loaded, require);

  if (typeof loaded.exports.withNoBreakSpacesInLocale !== "function") {
    throw new Error(`${source} exports no withNoBreakSpacesInLocale.`);
  }

  const setter = {
    withNoBreakSpacesInLocale: loaded.exports.withNoBreakSpacesInLocale,
    files: files,
    digest: digestOfFiles(files),
  };

  compiledSetters.set(source, setter);

  return setter;
}

/**
 * A shipped locale as the module the bundle carries: one default export, the
 * locale's JSON text handed to JSON.parse (#8650).
 *
 * Handed to esbuild's json loader, a locale became a module with a named
 * export for top-level keys, and a lazily loaded locale is reached through
 * import(), which returns the whole namespace, so esbuild kept them: a
 * variable for each, the default object, and the export list. Unminified,
 * as the offline E2E fixtures build, it names every key, the Dashboard's
 * whole English sentences, three times: German's chunk was 17.5 MB for
 * 6.1 MB of words. Minified, only the keys that are names get an export,
 * a few per cent. As one string, each key is written once, and JSON.parse
 * reads it faster than the engine parses the same object literal.
 *
 * (Each letter outside ASCII written as a \u escape doubled Persian,
 * Arabic, Russian and Hindi chunks in production too; createConfig's
 * charset: "utf8" writes them as they are.)
 *
 * Every importer reads the default export: a static `import en from
 * ".../en.json"`, and a lazy loader's `(await import(...)).default`. A
 * language whose words the build set as it sets a line says so beside it
 * (NO_BREAK_SPACES_SET_EXPORT, #12409).
 * @param {Object} locale - The locale as it ships
 * @param {Object} [options]
 * @param {boolean} [options.noBreakSpacesSet] - Its words are set as its language sets a line
 * @returns {string} The module's source
 */
function getLocaleModule(locale, options) {
  const lines = [
    `export default JSON.parse(${JSON.stringify(JSON.stringify(locale))});`,
  ];

  if (options && options.noBreakSpacesSet) {
    lines.push(`export const ${NO_BREAK_SPACES_SET_EXPORT} = true;`);
  }

  return `${lines.join("\n")}\n`;
}

/*
 * A language in parts, for a frontend whose code loads its areas lazily
 * (the Dashboard, #12408). A production build plans the parts from a first
 * build of the bundle (esbuild-locale-areas.js): the core, every sentence
 * the first load can draw, and shards, the rest, each loaded with the areas
 * that spell its sentences. The plan names:
 *
 *   areas            - each area, as the code that loads it names it
 *                      ("./Routes/IncidentsRoutes");
 *   shards           - each part beyond the core: its name, the areas that
 *                      load it and its sentences;
 *   sentences        - every sentence the fallback holds (getLocaleSentences);
 *   shardsOfSentence - the shards a sentence outside the core goes in, by
 *                      index;
 *   shardsOfArea     - the shards an area loads, by index;
 *   digest           - what tells two plans apart.
 *
 * A key goes where its sentence goes (getSentenceOfKey): a plural's forms
 * and their marks travel with the sentence, as the lookup reads them
 * together. A key of no sentence the plan places - a nested key, a key the
 * fallback lacks - stays in the core.
 */

// The suffixes the lookup reads a sentence's plural forms under (Common/Types/Translator.ts).
const PLURAL_FORM_SUFFIX = /_(zero|one|two|few|many|other)$/;

/**
 * The sentence a locale key belongs to: a plural form ("<sentence>_one") and
 * its mark ("<sentence>_one_sameAsEnglish") belong to the sentence, when it
 * is one of `sentences`; any other key is a sentence of its own.
 * @param {string} key
 * @param {Set<string>} sentences
 * @returns {string}
 */
function getSentenceOfKey(key, sentences) {
  const unmarked = key.endsWith(SAME_AS_ENGLISH_MARK)
    ? key.slice(0, -SAME_AS_ENGLISH_MARK.length)
    : key;
  const form = PLURAL_FORM_SUFFIX.exec(unmarked);

  if (form && sentences.has(unmarked.slice(0, form.index))) {
    return unmarked.slice(0, form.index);
  }

  return key;
}

/**
 * The sentences of a fallback locale: each flat key's, a plural's forms
 * folded into its sentence. A nested key is none of them: the code names a
 * path into it ("navbar.items.formsTitle"), never the key.
 * @param {Object} fallback - The parsed fallback locale file
 * @returns {Set<string>}
 */
function getLocaleSentences(fallback) {
  const flat = new Set(
    Object.keys(fallback).filter((key) => {
      return typeof fallback[key] === "string";
    }),
  );
  const sentences = new Set();

  for (const key of flat) {
    sentences.add(getSentenceOfKey(key, flat));
  }

  return sentences;
}

/**
 * A shipped locale in the parts a plan names: the core and each shard's
 * entries, all in the locale's order. An entry goes in every shard the plan
 * puts its sentence in, and in the core when it puts it in none.
 * @param {Object} locale - The locale as it ships
 * @param {Object} plan - The plan (above)
 * @returns {{ core: Object, shards: Array<Object> }} New objects, by the plan's shard indices
 */
function splitLocaleByPlan(locale, plan) {
  const core = {};
  const shards = plan.shards.map(() => {
    return {};
  });

  for (const key of Object.keys(locale)) {
    const value = locale[key];
    const indices =
      typeof value === "string"
        ? plan.shardsOfSentence.get(getSentenceOfKey(key, plan.sentences))
        : undefined;

    if (!indices) {
      core[key] = value;
      continue;
    }

    for (const index of indices) {
      shards[index][key] = value;
    }
  }

  return { core, shards };
}

/*
 * The export a language's module hands its shards out under, by area: what
 * the Dashboard's Utils/I18nLocaleLoader.ts reads.
 */
const AREA_SHARDS_EXPORT = "areaShards";

// The namespace a language's shards are modules of: "<code>.<shard name>.json".
const LOCALE_SHARD_NAMESPACE = "oneuptime-locale-shard";

// How a language's module names one of its shards: "oneuptime-locale-shard:de/3".
const LOCALE_SHARD_SPECIFIER = new RegExp(
  `^${LOCALE_SHARD_NAMESPACE}:([^/]+)/(\\d+)$`,
);

/**
 * A language's module when it ships in parts: its core as its default
 * export (getLocaleModule), and AREA_SHARDS_EXPORT, which hands each area
 * the loaders of the shards it needs. Each loader is a dynamic import, so
 * each shard is a chunk of its own, fetched when an area that needs it
 * loads. A shard this language has no entries in, and an area left needing
 * none, are left out. The loaders are an array's elements, which no
 * variable names: keepNames would wrap a named one in a helper the module
 * then imports.
 * @param {Object} options
 * @param {Object} options.core - The core's entries
 * @param {Array<Object>} options.shards - Each shard's entries, by the plan's indices
 * @param {Object} options.plan - The plan (above)
 * @param {Function} options.specifierOf - The specifier the module imports the shard at an index by
 * @param {boolean} [options.noBreakSpacesSet] - Its words, the shards' too, are set as its language sets a line (getLocaleModule)
 * @returns {string} The module's source
 */
function getAreaLocaleModule(options) {
  const { core, shards, plan, specifierOf, noBreakSpacesSet } = options;
  const loaders = [];
  const positions = new Map();

  shards.forEach((entries, index) => {
    if (Object.keys(entries).length > 0) {
      positions.set(index, loaders.length);
      loaders.push(`  () => import(${JSON.stringify(specifierOf(index))}),`);
    }
  });

  const areas = [];

  for (const area of plan.areas) {
    const needed = (plan.shardsOfArea.get(area) || []).filter((index) => {
      return positions.has(index);
    });

    if (needed.length > 0) {
      areas.push(
        `  ${JSON.stringify(area)}: [${needed
          .map((index) => {
            return `shards[${positions.get(index)}]`;
          })
          .join(", ")}],`,
      );
    }
  }

  return [
    getLocaleModule(core, { noBreakSpacesSet: noBreakSpacesSet }),
    "const shards = [",
    ...loaders,
    "];",
    `export const ${AREA_SHARDS_EXPORT} = {`,
    ...areas,
    "};",
    "",
  ].join("\n");
}

/*
 * ONLY THE WORDS A FRONTEND SPELLS (#22102).
 *
 * A public dashboard draws the Dashboard's widgets, so it needs their words
 * in its visitor's language out of the Dashboard's locale files: 7 to 12 MB
 * each, one sentence in twenty of which a widget can draw. With onlySpelled
 * build() ships of each language only the words this frontend's own code
 * spells: read, as the areas are, from a first build of the bundle
 * (esbuild-locale-areas.js), with each locale and each module of `except`
 * empty. Those modules are in the bundle, but the page never draws what
 * they say (the public dashboard's: a widget's settings, which only edit
 * mode opens), so their words, and those of the code only they load, stay
 * out. The plan names:
 *
 *   sentences - every sentence the fallback holds (getLocaleSentences);
 *   spelled   - the words the code spells: sentences, and the paths it
 *               reads nested entries by;
 *   digest    - what tells two plans apart.
 *
 * A word no code spells - one put together while the page runs, or one that
 * only a server's answer names - reads in the fallback's language. That is
 * what sets this apart from the areas, which load every such word first:
 * for a frontend that draws little, those are most of a language.
 */

/**
 * The paths code reads a fallback locale's nested entries by:
 * "navbar.items.formsTitle".
 * @param {Object} fallback - The parsed fallback locale file
 * @returns {Set<string>}
 */
function getNestedPaths(fallback) {
  const paths = new Set();
  const addPathsOf = (tree, parent) => {
    for (const key of Object.keys(tree)) {
      if (isLocaleTree(tree[key])) {
        addPathsOf(tree[key], `${parent}${key}.`);
      } else if (parent) {
        paths.add(`${parent}${key}`);
      }
    }
  };

  addPathsOf(fallback, "");

  return paths;
}

/**
 * A shipped locale with only the words a plan says the code spells: a
 * sentence's entry, with its plural forms and their marks
 * (getSentenceOfKey), and a nested entry by its path. In the locale's order.
 * @param {Object} locale - The locale as it ships
 * @param {Object} plan - { sentences, spelled }
 * @param {string} [parent] - The path of `locale` in the whole one, with its dot
 * @returns {Object} A new object; the input is not changed
 */
function getSpelledLocale(locale, plan, parent = "") {
  const result = {};

  for (const key of Object.keys(locale)) {
    const value = locale[key];

    if (isLocaleTree(value)) {
      const nested = getSpelledLocale(value, plan, `${parent}${key}.`);

      if (Object.keys(nested).length > 0) {
        result[key] = nested;
      }

      continue;
    }

    const word = parent
      ? `${parent}${key}`
      : getSentenceOfKey(key, plan.sentences);

    if (plan.spelled.has(word)) {
      result[key] = value;
    }
  }

  return result;
}

// What a module of onlySpelled.except is while the build reads what code spells.
const EMPTY_MODULE = "module.exports = {};\n";

/**
 * Matches each of `paths`, and everything under one that is a directory: an
 * onLoad filter, so esbuild asks the plugin about no other file.
 * @param {Array<string>} paths - Absolute paths
 * @returns {RegExp}
 */
function getPathsFilter(paths) {
  const escaped = paths.map((file) => {
    return file.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  });

  return new RegExp(`^(?:${escaped.join("|")})(?:$|[/\\\\])`);
}

// Each plugin made with the areas option, to its handle (getLocaleAreasHandle).
const localeAreaHandles = new WeakMap();

// Each one made with the onlySpelled option, to its own (getSpelledLocalesHandle).
const spelledLocalesHandles = new WeakMap();

function assertOptionalOnlySpelled(onlySpelled, others) {
  if (onlySpelled === undefined) {
    return;
  }

  if (typeof onlySpelled !== "object" || onlySpelled === null) {
    throw new Error(
      'createRuntimeLocalesPlugin: "onlySpelled" must be an object when given.',
    );
  }

  if (others.areas !== undefined || others.shipsWholeLocales) {
    throw new Error(
      'createRuntimeLocalesPlugin: "onlySpelled" ships a part of each language, so it takes neither "areas" nor "shipsWholeLocales" beside it.',
    );
  }

  if (onlySpelled.except === undefined) {
    return;
  }

  if (!Array.isArray(onlySpelled.except)) {
    throw new Error(
      'createRuntimeLocalesPlugin: "onlySpelled.except" must be a list of paths when given.',
    );
  }

  for (const file of onlySpelled.except) {
    assertNonEmptyString(file, "onlySpelled.except");
    assertAbsolutePath(file, "onlySpelled.except");
  }
}

function assertOptionalAreas(areas) {
  if (areas === undefined) {
    return;
  }

  if (typeof areas !== "object" || areas === null) {
    throw new Error(
      'createRuntimeLocalesPlugin: "areas" must be an object when given.',
    );
  }

  assertNonEmptyString(areas.importer, "areas.importer");
  assertAbsolutePath(areas.importer, "areas.importer");

  if (
    areas.minimumSharedBytes !== undefined &&
    !(
      Number.isInteger(areas.minimumSharedBytes) &&
      areas.minimumSharedBytes >= 0
    )
  ) {
    throw new Error(
      'createRuntimeLocalesPlugin: "areas.minimumSharedBytes" must be a whole number of bytes when given.',
    );
  }

  if (areas.dataSources === undefined) {
    return;
  }

  const { directories, except } = areas.dataSources || {};

  if (!Array.isArray(directories) || directories.length === 0) {
    throw new Error(
      'createRuntimeLocalesPlugin: "areas.dataSources.directories" must list at least one directory.',
    );
  }

  if (except !== undefined && !Array.isArray(except)) {
    throw new Error(
      'createRuntimeLocalesPlugin: "areas.dataSources.except" must be a list of directories when given.',
    );
  }

  for (const directory of [...directories, ...(except || [])]) {
    assertNonEmptyString(directory, "areas.dataSources");
    assertAbsolutePath(directory, "areas.dataSources");
  }
}

/**
 * The esbuild plugin: every <code>.json directly in localesDirectory is
 * bundled as getRuntimeLocale() makes it - or, with shipsWholeLocales, as
 * getMarkedLocale() does - whether it is imported statically (en.json) or
 * through a template-literal dynamic import (the lazy chunks). Other JSON
 * files are left to esbuild.
 *
 * With areas, the plugin can ship each language but the fallback in parts
 * (getAreaLocaleModule). It does when the build hands it a plan through
 * its handle (getLocaleAreasHandle), as a production build() does
 * (esbuild-locale-areas.js); until then it ships each language whole, as a
 * development build and watch mode do. While the build reads which code
 * spells which sentence (handle.analyze()), each locale is an empty module.
 *
 * With onlySpelled, the plugin can ship of each language but the fallback
 * only the words this build's own code spells (getSpelledLocale): by the
 * plan build() hands over, and whole until then, as watch mode does.
 *
 * With setsNoBreakSpaces, every language but the fallback ships with its
 * words set as the language sets a line, against the fallback as it ships
 * (getNoBreakSpacesSetter), its parts too, and its module says so
 * (NO_BREAK_SPACES_SET_EXPORT): the page sets only a language whose module
 * does not.
 * @param {Object} options
 * @param {string} options.localesDirectory - Absolute path of the directory holding <code>.json
 * @param {string} options.fallbackLanguage - The statically bundled language i18next falls back to, e.g. "en"
 * @param {string} [options.sameAsEnglishFile] - Absolute path of the JSON array of the fallback's texts every language holds as they are
 * @param {string} [options.progressDirectory] - Absolute path of the directory holding each language's <code>.json progress file, whose "sameAsEnglish" array lists the texts that language holds as they are
 * @param {boolean} [options.shipsWholeLocales] - Ship every locale whole, adding only the marks (getMarkedLocale), rather than without what the fallback reads the same (getRuntimeLocale)
 * @param {Object} [options.areas] - Ship each language in parts by area: { importer, minimumSharedBytes, dataSources }, importer the absolute path of the module whose dynamic imports load the areas, dataSources ({ directories, except }) the code that can hand a page a sentence as data, whose every sentence loads first
 * @param {Object} [options.onlySpelled] - Ship of each language only the words the bundle's code spells: { except }, the absolute paths of modules, or directories of them, whose words the page never draws
 * @param {boolean} [options.setsNoBreakSpaces] - Ship each language but the fallback with its words set as it sets a line, and say so in its module
 * @returns {{ name: string, setup: Function }}
 */
function createRuntimeLocalesPlugin(options) {
  const {
    localesDirectory,
    fallbackLanguage,
    sameAsEnglishFile,
    progressDirectory,
    shipsWholeLocales,
    areas,
    onlySpelled,
    setsNoBreakSpaces,
  } = options || {};

  assertNonEmptyString(localesDirectory, "localesDirectory");
  assertNonEmptyString(fallbackLanguage, "fallbackLanguage");
  assertAbsolutePath(localesDirectory, "localesDirectory");
  assertOptionalAbsolutePath(sameAsEnglishFile, "sameAsEnglishFile");
  assertOptionalAbsolutePath(progressDirectory, "progressDirectory");
  assertOptionalBoolean(shipsWholeLocales, "shipsWholeLocales");
  assertOptionalAreas(areas);
  assertOptionalOnlySpelled(onlySpelled, { areas, shipsWholeLocales });
  assertOptionalBoolean(setsNoBreakSpaces, "setsNoBreakSpaces");

  const shipLocale = shipsWholeLocales ? getMarkedLocale : getRuntimeLocale;

  /*
   * In watch mode esbuild calls onLoad again on every rebuild, and parsing
   * seventeen 2 MB files is most of a rebuild. A result is kept with digests
   * of the texts it was made from and reused while they are unchanged.
   */
  const results = new Map();
  /*
   * The fallback as its file holds it, and as it ships: what each other
   * language's words are set against, as the page set them (#12409).
   */
  const parsedFallback = {
    digest: undefined,
    tree: undefined,
    shipped: undefined,
  };
  const parsedSameAsEnglish = { digest: undefined, list: [] };

  /*
   * How the locales ship: "whole", "analysis" (empty, while the build reads
   * which code spells which sentence), "split" by the plan of areas or
   * "spelled" by the plan of onlySpelled. And each language's parts, which
   * its shards' modules are made from.
   */
  const shipping = { mode: "whole", plan: undefined };
  const splits = new Map();

  const plugin = {
    name: RUNTIME_LOCALES_PLUGIN_NAME,
    setup(build) {
      // A missing directory fails the build here rather than shipping it all.
      const directory = fs.realpathSync(localesDirectory);
      const fallbackPath = path.join(directory, `${fallbackLanguage}.json`);
      /*
       * Named lists must be there: without them every form a language words
       * as English does on purpose would ship unmarked, and read as English.
       * A language need not have a progress file.
       */
      const sameAsEnglishPath =
        sameAsEnglishFile === undefined
          ? undefined
          : fs.realpathSync(sameAsEnglishFile);
      const progressPath =
        progressDirectory === undefined
          ? undefined
          : fs.realpathSync(progressDirectory);

      build.onLoad({ filter: /\.json$/, namespace: "file" }, (args) => {
        if (fs.realpathSync(path.dirname(args.path)) !== directory) {
          return undefined;
        }

        // What code spells is read without the words: no build ships this.
        if (shipping.mode === "analysis") {
          return { contents: "export default {};\n", loader: "js" };
        }

        const language = path.basename(args.path, ".json");
        const isFallback = language === fallbackLanguage;
        const splitsLanguage = shipping.mode === "split" && !isFallback;
        const keepsSpelled = shipping.mode === "spelled" && !isFallback;
        const text = fs.readFileSync(args.path, "utf8");
        const fallbackText = isFallback
          ? ""
          : fs.readFileSync(fallbackPath, "utf8");
        const fallbackDigest = isFallback ? "" : digestOf(fallbackText);
        /*
         * The lists only mark this language's "_one" forms, so the fallback
         * reads none.
         */
        const readsSameAsEnglish =
          !isFallback && sameAsEnglishPath !== undefined;
        const sameAsEnglishText = readsSameAsEnglish
          ? fs.readFileSync(sameAsEnglishPath, "utf8")
          : "";
        const sameAsEnglishDigest = digestOf(sameAsEnglishText);
        const languageProgressPath =
          isFallback || progressPath === undefined
            ? undefined
            : path.join(progressPath, `${language}.json`);
        const readsProgress =
          languageProgressPath !== undefined &&
          fs.existsSync(languageProgressPath);
        const progressText = readsProgress
          ? fs.readFileSync(languageProgressPath, "utf8")
          : "";
        // What sets every language's words but the fallback's (#12409).
        const setter =
          setsNoBreakSpaces && !isFallback
            ? getNoBreakSpacesSetter({ esbuild: build.esbuild })
            : undefined;
        const inputs = [
          digestOf(text),
          fallbackDigest,
          readsSameAsEnglish ? sameAsEnglishDigest : "",
          readsProgress ? digestOf(progressText) : "",
          splitsLanguage || keepsSpelled ? shipping.plan.digest : "",
          setter ? setter.digest : "",
        ].join(" ");
        const cached = results.get(args.path);

        if (cached && cached.inputs === inputs) {
          if (cached.split) {
            splits.set(language, cached.split);
          }

          return cached.result;
        }

        if (!isFallback && parsedFallback.digest !== fallbackDigest) {
          parsedFallback.tree = parseLocaleText(fallbackText, fallbackPath);
          parsedFallback.shipped = undefined;
          parsedFallback.digest = fallbackDigest;
        }

        if (setter && parsedFallback.shipped === undefined) {
          parsedFallback.shipped = shipLocale({
            language: fallbackLanguage,
            fallbackLanguage: fallbackLanguage,
            locale: parsedFallback.tree,
            fallback: undefined,
            sameAsEnglish: [],
          });
        }

        if (
          readsSameAsEnglish &&
          parsedSameAsEnglish.digest !== sameAsEnglishDigest
        ) {
          parsedSameAsEnglish.list = parseSameAsEnglishList(
            sameAsEnglishText,
            sameAsEnglishPath,
          );
          parsedSameAsEnglish.digest = sameAsEnglishDigest;
        }

        const sameAsEnglish = [
          ...(readsSameAsEnglish ? parsedSameAsEnglish.list : []),
          ...(readsProgress
            ? parseProgressList(progressText, languageProgressPath)
            : []),
        ];

        /*
         * A change to the fallback, to a list this locale was marked from,
         * or to the code that sets its words, changes what this locale
         * ships.
         */
        const watchFiles = [];

        if (!isFallback) {
          watchFiles.push(fallbackPath);
        }

        if (setter) {
          watchFiles.push(...setter.files);
        }

        if (readsSameAsEnglish) {
          watchFiles.push(sameAsEnglishPath);
        }

        if (readsProgress) {
          watchFiles.push(languageProgressPath);
        }

        const trimmed = shipLocale({
          language: language,
          fallbackLanguage: fallbackLanguage,
          locale: parseLocaleText(text, args.path),
          fallback: isFallback ? undefined : parsedFallback.tree,
          sameAsEnglish: sameAsEnglish,
        });
        const kept = keepsSpelled
          ? getSpelledLocale(trimmed, shipping.plan)
          : trimmed;
        /*
         * Its words as the page draws them, set once here (#12409), before
         * a split: each entry is set against its own English, so the core
         * and each shard read as the language would whole.
         */
        const shipped = setter
          ? setter.withNoBreakSpacesInLocale({
              locale: kept,
              language: language,
              english: parsedFallback.shipped,
            })
          : kept;
        const split = splitsLanguage
          ? splitLocaleByPlan(shipped, shipping.plan)
          : undefined;

        if (split) {
          splits.set(language, split);
        }

        const result = {
          contents: split
            ? getAreaLocaleModule({
                core: split.core,
                shards: split.shards,
                plan: shipping.plan,
                specifierOf: (index) => {
                  return `${LOCALE_SHARD_NAMESPACE}:${language}/${index}`;
                },
                noBreakSpacesSet: Boolean(setter),
              })
            : getLocaleModule(shipped, { noBreakSpacesSet: Boolean(setter) }),
          loader: "js",
          watchFiles: watchFiles,
        };

        results.set(args.path, { inputs: inputs, result: result, split });

        return result;
      });

      /*
       * Empty while the build reads what code spells: a module whose words
       * the page never draws. One that is not there fails the build, so a
       * file that moved never brings its words back unseen.
       */
      if (onlySpelled && onlySpelled.except && onlySpelled.except.length > 0) {
        const except = onlySpelled.except.map((file) => {
          return fs.realpathSync(file);
        });

        build.onLoad(
          { filter: getPathsFilter(except), namespace: "file" },
          () => {
            return shipping.mode === "analysis"
              ? { contents: EMPTY_MODULE, loader: "js" }
              : undefined;
          },
        );
      }

      if (!areas) {
        return;
      }

      /*
       * A language's shard, as its module imports it: a module named for
       * the language and the shard ("de.IncidentsRoutes.json"), so its
       * chunk is "de.IncidentsRoutes-<hash>.js".
       */
      build.onResolve({ filter: LOCALE_SHARD_SPECIFIER }, (args) => {
        const [, language, index] = LOCALE_SHARD_SPECIFIER.exec(args.path);
        const shard = shipping.plan && shipping.plan.shards[Number(index)];

        if (!shard) {
          return {
            errors: [
              {
                text: `${args.path}: the plan the build split with has no such shard.`,
              },
            ],
          };
        }

        return {
          path: `${language}.${shard.name}.json`,
          namespace: LOCALE_SHARD_NAMESPACE,
          pluginData: { language: language, index: Number(index) },
        };
      });

      build.onLoad(
        { filter: /.*/, namespace: LOCALE_SHARD_NAMESPACE },
        (args) => {
          const split = splits.get(args.pluginData.language);

          if (!split) {
            return {
              errors: [
                { text: `${args.path}: its language was not split before it.` },
              ],
            };
          }

          return {
            contents: getLocaleModule(split.shards[args.pluginData.index]),
            loader: "js",
          };
        },
      );
    },
  };

  /*
   * What build() hands the plugin (planLocaleAreas and planSpelledLocales,
   * esbuild-locale-areas.js): read which code spells which sentence, then
   * ship by the plan made of it. whole() takes the plugin back to shipping
   * each language whole. Kept beside the plugin, since esbuild takes a
   * plugin with nothing but its name and setup.
   */
  const handle = {
    readFallback: () => {
      const fallbackPath = path.join(
        localesDirectory,
        `${fallbackLanguage}.json`,
      );

      return parseLocaleText(
        fs.readFileSync(fallbackPath, "utf8"),
        fallbackPath,
      );
    },
    analyze: () => {
      shipping.mode = "analysis";
      shipping.plan = undefined;
    },
    whole: () => {
      shipping.mode = "whole";
      shipping.plan = undefined;
    },
  };

  if (areas) {
    localeAreaHandles.set(plugin, {
      ...handle,
      importer: areas.importer,
      minimumSharedBytes: areas.minimumSharedBytes,
      dataSources: areas.dataSources,
      split: (plan) => {
        shipping.mode = "split";
        shipping.plan = plan;
      },
    });
  }

  if (onlySpelled) {
    spelledLocalesHandles.set(plugin, {
      ...handle,
      keepSpelled: (plan) => {
        shipping.mode = "spelled";
        shipping.plan = plan;
      },
    });
  }

  return plugin;
}

/**
 * The handle build() plans a plugin's languages through, for a plugin made
 * with the areas option; undefined for any other.
 * @param {Object} plugin
 * @returns {Object|undefined}
 */
function getLocaleAreasHandle(plugin) {
  return plugin && typeof plugin === "object"
    ? localeAreaHandles.get(plugin)
    : undefined;
}

/**
 * The same for a plugin made with the onlySpelled option; undefined for any
 * other.
 * @param {Object} plugin
 * @returns {Object|undefined}
 */
function getSpelledLocalesHandle(plugin) {
  return plugin && typeof plugin === "object"
    ? spelledLocalesHandles.get(plugin)
    : undefined;
}

module.exports = {
  RUNTIME_LOCALES_PLUGIN_NAME,
  isLocaleTree,
  withoutIdentityEntries,
  withoutFallbackEntries,
  getPluralOneFormKeys,
  usesPluralOneForm,
  SAME_AS_ENGLISH_MARK,
  getSameAsEnglishMarks,
  getRuntimeLocale,
  getMarkedLocale,
  NO_BREAK_SPACES_SOURCE,
  NO_BREAK_SPACES_SET_EXPORT,
  getNoBreakSpacesSetter,
  getLocaleModule,
  getSentenceOfKey,
  getLocaleSentences,
  getNestedPaths,
  getSpelledLocale,
  splitLocaleByPlan,
  AREA_SHARDS_EXPORT,
  LOCALE_SHARD_NAMESPACE,
  getAreaLocaleModule,
  createRuntimeLocalesPlugin,
  getLocaleAreasHandle,
  getSpelledLocalesHandle,
};
