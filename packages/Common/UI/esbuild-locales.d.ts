/*
 * Types for esbuild-locales.js, which stays CommonJS so the frontends'
 * esbuild.config.js files can require it as plain node scripts.
 */

export type RuntimeLocaleNode = string | RuntimeLocaleTree;

export interface RuntimeLocaleTree {
  [key: string]: RuntimeLocaleNode;
}

export interface RuntimeLocaleOptions {
  // The locale's code, e.g. "de".
  language: string;
  // The language i18next falls back to, e.g. "en".
  fallbackLanguage: string;
  // The parsed locale file.
  locale: RuntimeLocaleTree;
  // The parsed fallback locale file; required unless language is the fallback.
  fallback?: RuntimeLocaleTree | undefined;
  /*
   * The fallback's texts the language holds as they are, on purpose (its
   * same-as-English list): its "_one" forms among them ship with a mark.
   */
  sameAsEnglish?: ReadonlyArray<string> | undefined;
}

export interface SameAsEnglishMarksOptions {
  // The locale's code, e.g. "fr".
  language: string;
  // The parsed locale file.
  locale: RuntimeLocaleTree;
  // The parsed fallback locale file.
  fallback: RuntimeLocaleTree;
  // The fallback's texts the language holds as they are, on purpose.
  sameAsEnglish?: ReadonlyArray<string> | undefined;
}

export interface RuntimeLocalesPluginOptions {
  // Absolute path of the directory holding <code>.json.
  localesDirectory: string;
  // The statically bundled language i18next falls back to, e.g. "en".
  fallbackLanguage: string;
  /*
   * Absolute path of the JSON array of the fallback's texts every language
   * holds as they are (the Dashboard's i18n/SameAsEnglish.json).
   */
  sameAsEnglishFile?: string | undefined;
  /*
   * Absolute path of the directory holding each language's <code>.json
   * progress file, whose "sameAsEnglish" array lists the texts that language
   * holds as they are (the Dashboard's i18n/Progress).
   */
  progressDirectory?: string | undefined;
  /*
   * Ship every locale whole, as its file holds it, adding only the marks
   * (getMarkedLocale) - for a frontend that bundles its locales whole. Left
   * out, each locale ships without what the fallback reads the same
   * (getRuntimeLocale), as the Dashboard's and the Admin Dashboard's do.
   */
  shipsWholeLocales?: boolean | undefined;
  /*
   * Ship each language but the fallback in parts by area, in a production
   * build (esbuild-locale-areas.js): the Dashboard's.
   */
  areas?: LocaleAreasOptions | undefined;
  /*
   * Ship of each language but the fallback only the words the bundle's own
   * code spells (esbuild-locale-areas.js): the public dashboard's, which
   * draws the Dashboard's widgets (#22102). It takes neither areas nor
   * shipsWholeLocales beside it.
   */
  onlySpelled?: OnlySpelledOptions | undefined;
  /*
   * Ship each language but the fallback with its words set as it sets a
   * line (Common/Types/NoBreakSpaces), its parts too, and say so in its
   * module (NO_BREAK_SPACES_SET_EXPORT): the Dashboard's and the Admin
   * Dashboard's, whose pages set only words the build did not (#12409).
   */
  setsNoBreakSpaces?: boolean | undefined;
}

// What the build sets a language's words with (getNoBreakSpacesSetter).
export interface NoBreakSpacesSetter {
  // Common/Types/NoBreakSpaces' withNoBreakSpacesInLocale, compiled for the build.
  withNoBreakSpacesInLocale: (input: {
    locale: RuntimeLocaleTree;
    language: string;
    english?: RuntimeLocaleTree | undefined;
  }) => RuntimeLocaleTree;
  // The files it was compiled from, absolute.
  files: Array<string>;
  // A digest of those files as they were compiled.
  digest: string;
}

export interface NoBreakSpacesSetterOptions {
  // The esbuild to compile with: a plugin's build's own; else this package's.
  esbuild?: unknown;
  // The module to compile, absolute: NO_BREAK_SPACES_SOURCE unless given.
  source?: string | undefined;
}

export interface LocaleDataSources {
  // Absolute paths of the directories whose TypeScript is read.
  directories: ReadonlyArray<string>;
  // Absolute paths of directories under those that are not.
  except?: ReadonlyArray<string> | undefined;
}

export interface LocaleAreasOptions {
  // Absolute path of the module whose dynamic imports load the areas (src/App.tsx).
  importer: string;
  // The English a group of sentences several areas spell needs to be a shard of its own.
  minimumSharedBytes?: number | undefined;
  /*
   * The code that can hand a page a sentence as data - the server's, and
   * the code it shares with the page: each sentence it spells loads first.
   */
  dataSources?: LocaleDataSources | undefined;
}

export interface OnlySpelledOptions {
  /*
   * Absolute paths of modules, or of directories of them, that are in the
   * bundle and whose words the page never draws: those words, and those of
   * the code only they load, do not count as spelled.
   */
  except?: ReadonlyArray<string> | undefined;
}

export interface RuntimeLocalesPlugin {
  name: string;
  setup: (build: unknown) => void;
}

// The plan of a language's parts (getLocaleAreaPlan, esbuild-locale-areas.js).
export interface LocaleAreaPlan {
  // Each area, as the importer imports it ("./Routes/LogsRoutes").
  areas: Array<string>;
  // Each import of the importer's that is not an area, and why.
  skipped: Array<{ area: string; reason: string }>;
  // Each shard: its name, the areas that load it and its sentences.
  shards: Array<{
    name: string;
    areas: Array<string>;
    sentences: Array<string>;
  }>;
  // Every sentence of the fallback (getLocaleSentences).
  sentences: Set<string>;
  // The shards each sentence is in, by index; a sentence in none loads first.
  shardsOfSentence: Map<string, Array<number>>;
  // The shards each area loads, by index.
  shardsOfArea: Map<string, Array<number>>;
  // How many sentences load first, and how many of those only as data.
  coreSentences: number;
  dataSentences: number;
  // A digest of the shards, which a locale's cached module is kept by.
  digest: string;
}

// The plan of what a build that ships only the words its code spells ships.
export interface SpelledLocalesPlan {
  // Every sentence of the fallback (getLocaleSentences).
  sentences: Set<string>;
  // The words the code spells: sentences, and paths of nested entries.
  spelled: Set<string>;
  // A digest of the words, which a locale's cached module is kept by.
  digest: string;
}

// A language's parts: its core and each shard's entries, by the plan's indices.
export interface LocaleSplit {
  core: RuntimeLocaleTree;
  shards: Array<RuntimeLocaleTree>;
}

// What a production build() plans a plugin made with areas through.
export interface LocaleAreasHandle {
  importer: string;
  minimumSharedBytes: number | undefined;
  dataSources: LocaleDataSources | undefined;
  readFallback: () => RuntimeLocaleTree;
  analyze: () => void;
  split: (plan: LocaleAreaPlan) => void;
  whole: () => void;
}

// The same for a plugin made with onlySpelled.
export interface SpelledLocalesHandle {
  readFallback: () => RuntimeLocaleTree;
  analyze: () => void;
  keepSpelled: (plan: SpelledLocalesPlan) => void;
  whole: () => void;
}

export const RUNTIME_LOCALES_PLUGIN_NAME: string;

export function isLocaleTree(node: unknown): node is RuntimeLocaleTree;

export function withoutIdentityEntries(
  tree: RuntimeLocaleTree,
): RuntimeLocaleTree;

export function withoutFallbackEntries(
  locale: RuntimeLocaleTree,
  fallback: RuntimeLocaleTree | undefined,
): RuntimeLocaleTree;

// The flat "<key>_one" keys beside a "<key>": a plural's "one" forms.
export function getPluralOneFormKeys(tree: RuntimeLocaleTree): Array<string>;

// Whether the language's plural rules have a "one" form (Intl.PluralRules).
export function usesPluralOneForm(language: string): boolean;

/*
 * The suffix of a "_one" form's mark, which says the language words that form
 * as English does on purpose (SAME_AS_ENGLISH_MARK in Common/Types/
 * Translator.ts).
 */
export const SAME_AS_ENGLISH_MARK: string;

// The marks of the "_one" forms the language words as the fallback does.
export function getSameAsEnglishMarks(
  options: SameAsEnglishMarksOptions,
): Record<string, string>;

export function getRuntimeLocale(
  options: RuntimeLocaleOptions,
): RuntimeLocaleTree;

/*
 * The copy of one locale bundled whole: every entry its file holds, with the
 * mark of each "_one" form it words as the fallback does right after it.
 */
export function getMarkedLocale(
  options: RuntimeLocaleOptions,
): RuntimeLocaleTree;

// The module the build sets a language's words with: Common/Types/NoBreakSpaces.ts.
export const NO_BREAK_SPACES_SOURCE: string;

// The export a language's module says the build set its words under.
export const NO_BREAK_SPACES_SET_EXPORT: string;

/*
 * withNoBreakSpacesInLocale, compiled for this process, once, and again
 * when one of the files it was compiled from changes.
 */
export function getNoBreakSpacesSetter(
  options?: NoBreakSpacesSetterOptions,
): NoBreakSpacesSetter;

/*
 * A shipped locale as one default export, its JSON handed to JSON.parse;
 * with noBreakSpacesSet, and the export that says its words are set.
 */
export function getLocaleModule(
  locale: RuntimeLocaleTree,
  options?: { noBreakSpacesSet?: boolean | undefined },
): string;

/*
 * The sentence a key words: the key without its same-as-English mark, and
 * without a plural form's suffix when the rest is a sentence of its own.
 */
export function getSentenceOfKey(key: string, sentences: Set<string>): string;

// The sentences of a parsed fallback locale: one for each key and its plural forms.
export function getLocaleSentences(fallback: RuntimeLocaleTree): Set<string>;

// The paths code reads a fallback locale's nested entries by: "header.help".
export function getNestedPaths(fallback: RuntimeLocaleTree): Set<string>;

// A shipped locale with only the words the plan says the code spells.
export function getSpelledLocale(
  locale: RuntimeLocaleTree,
  plan: Pick<SpelledLocalesPlan, "sentences" | "spelled">,
): RuntimeLocaleTree;

// A shipped locale in its parts, by the plan.
export function splitLocaleByPlan(
  locale: RuntimeLocaleTree,
  plan: LocaleAreaPlan,
): LocaleSplit;

// The name of the export that hands each area its shards' loaders.
export const AREA_SHARDS_EXPORT: string;

// The namespace a language's shards are modules in.
export const LOCALE_SHARD_NAMESPACE: string;

// A language's module when it ships in parts: its core, and each area's shards.
export function getAreaLocaleModule(options: {
  core: RuntimeLocaleTree;
  shards: Array<RuntimeLocaleTree>;
  plan: LocaleAreaPlan;
  specifierOf: (index: number) => string;
  // Its words, the shards' too, are set as its language sets a line.
  noBreakSpacesSet?: boolean | undefined;
}): string;

export function createRuntimeLocalesPlugin(
  options: RuntimeLocalesPluginOptions,
): RuntimeLocalesPlugin;

// The handle of a plugin made with areas; undefined for any other.
export function getLocaleAreasHandle(
  plugin: unknown,
): LocaleAreasHandle | undefined;

// The handle of a plugin made with onlySpelled; undefined for any other.
export function getSpelledLocalesHandle(
  plugin: unknown,
): SpelledLocalesHandle | undefined;
