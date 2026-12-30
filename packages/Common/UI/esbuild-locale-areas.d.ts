/*
 * Types for esbuild-locale-areas.js: which of a language's words each part
 * of a frontend needs, read from a build of it (#12408, #22102).
 */

import type {
  LocaleAreaPlan,
  LocaleDataSources,
  RuntimeLocaleTree,
  SpelledLocalesPlan,
} from "./esbuild-locales";

// What esbuild's metafile says of a build, as far as the plan reads it.
export interface LocaleAreaMetafile {
  inputs: Record<
    string,
    {
      imports?: Array<{ path: string; kind: string; original?: string }>;
    }
  >;
  outputs: Record<
    string,
    {
      entryPoint?: string;
      inputs: Record<string, unknown>;
      imports?: Array<{ path: string; kind: string }>;
    }
  >;
}

export interface LocaleAreaPlanOptions {
  metafile: LocaleAreaMetafile;
  // The text of a script the build wrote, by its path in the metafile.
  readOutput: (name: string) => string | undefined;
  // The entry point and the importer, as the metafile names them.
  entryPoint: string;
  importer: string;
  fallback: RuntimeLocaleTree;
  minimumSharedBytes?: number | undefined;
  /*
   * How many areas' shards a group under minimumSharedBytes may be copied
   * into: such a group that more areas spell joins the one shard of them all.
   */
  maximumCopies?: number | undefined;
  // Sentences that can reach any page as data, which load first.
  dataSentences?: Set<string> | undefined;
}

export const MINIMUM_SHARED_SHARD_BYTES: number;

export const MAXIMUM_SHARED_COPIES: number;

// The strings among `wanted` a script spells: strings, template text, names.
export function getSpelledStrings(
  code: string,
  wanted: Set<string>,
): Set<string>;

// The text of each string literal a TypeScript or JavaScript source writes.
export function getSourceLiterals(source: string): Array<string>;

// The sentences among `sentences` the code of `dataSources` spells.
export function getDataSentences(
  dataSources: LocaleDataSources,
  sentences: Set<string>,
): Set<string>;

export function getLocaleAreaPlan(
  options: LocaleAreaPlanOptions,
): LocaleAreaPlan;

/*
 * Plans a build's languages by area for the locales plugin that asks, and
 * hands it the plan: null when no plugin of `config` asks.
 */
export function planLocaleAreas(
  esbuild: unknown,
  config: Record<string, unknown>,
): Promise<LocaleAreaPlan | null>;

/*
 * Plans which words of a language a build ships for the locales plugin that
 * asks for only those its code spells, and hands it the plan: null when no
 * plugin of `config` asks.
 */
export function planSpelledLocales(
  esbuild: unknown,
  config: Record<string, unknown>,
): Promise<SpelledLocalesPlan | null>;

// The files a build wrote its languages' shards to, by absolute path.
export function getLocaleShardFiles(
  metafile: LocaleAreaMetafile,
  workingDirectory: string,
): Array<string>;

// What a build says of its plan.
export function describeLocaleAreaPlan(plan: LocaleAreaPlan): string;

// What it says of a plan of the words its code spells.
export function describeSpelledPlan(
  plan: Pick<SpelledLocalesPlan, "sentences" | "spelled">,
): string;
