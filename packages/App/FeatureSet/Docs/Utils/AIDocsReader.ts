import { ContentPath } from "./Config";
import {
  DOCS_SEARCH_COMPOUNDING_LANGUAGES,
  DOCS_SEARCH_WORD_ENDINGS,
  DocsSearchSynonym,
  DocsVocabularyMatch,
  DocsWordEndings,
  DocsWordForms,
  LATIN_SCRIPT_WORD,
  foldDocsSearchWord,
  getDocsSearchQuestionPhrases,
  getDocsSearchQuestionWords,
  getDocsSearchSeparableParticles,
  getDocsSearchSynonyms,
  getDocsWordEndings,
  getTypoAllowance,
} from "./DocsSearchWords";
import {
  AIDocsIndexedPage,
  AIDocsIndexedSection,
  AIDocsLanguageIndex,
  DocsIndexBuilder,
  DocsIndexSectionInput,
  DocsTermReader,
  IN_PAGE_GROUP,
  IN_PAGE_HEADINGS,
  IN_PAGE_SUMMARY,
  IN_PAGE_TITLE,
  IN_SECTION_TITLE,
} from "./DocsIndex";
import { DocsGlossaryEntry, GLOSSARY_PAGE, parseGlossary } from "./Glossary";
import DocsNav, { NavGroup, NavLink } from "./Nav";
import DocsPlaceholders from "./Placeholders";
import {
  DocsPageSummary,
  stripInlineMarkdown,
  summarizeDocsPage,
} from "./SearchIndex";
import {
  DEFAULT_DOCS_LANGUAGE,
  isSupportedDocsLanguage,
  makeT,
  TranslateFn,
} from "./I18n";
import { slugifyMarkdownHeading } from "Common/Server/Types/MarkdownSlugify";
import {
  AIDocsPage,
  AIDocsReader,
  AIDocsSearchHit,
  AIDocsSection,
} from "Common/Server/Utils/AI/Docs/AIDocsLibrary";
import LocalFile from "Common/Server/Utils/LocalFile";
import OneUptimeDate from "Common/Types/Date";

/*
 * THE DOCS, AS ASK AI READS THEM (issue #6828).
 *
 * Ask AI answers "how do I...?" from this installation's own docs: the
 * pages its docs site serves, in the reader's language where a page is
 * translated and in English where it is not - the copy the docs site
 * itself would show. Registered with Common's AIDocsLibrary when the Docs
 * feature set starts; the tools that call it are Common's DocsTools.
 *
 * Search reads every page in the nav in full - its title, headings, first
 * paragraph and body - so "get a text when my site is down" finds the page
 * that says how, not only one named after it. Words that most pages hold
 * ("monitor", "OneUptime") weigh little; a page's title and headings weigh
 * most. Each hit names the section that matched best, so an answer can
 * send the reader to the section, not just the page.
 *
 * The same index answers the docs' own search box and Search (Cmd/Ctrl+K)'s
 * Docs group (Utils/DocsSearch.ts, issue #6822). So it also keeps each
 * section's text (for the line a result shows), every word with how many
 * pages hold it (for a word typed with a wrong letter, or half typed), the
 * Glossary's other names as sections of their own, and which pages are
 * guides. A word a question misspells is read as the docs word it nearly
 * spells, and a reader's word for what the docs call otherwise ("pager")
 * as the docs' word (Utils/DocsSearchWords.ts). How the index holds all of
 * that in a few MB a language is Utils/DocsIndex.ts (#8818).
 */

export type {
  AIDocsIndexedPage,
  AIDocsIndexedSection,
  AIDocsLanguageIndex,
} from "./DocsIndex";

const TTL_MS: number = 10 * 60 * 1000;
/*
 * How long a language's index is kept with no search in it (#8818): a
 * server asked in a language once a day does not keep its index for the
 * other 23 hours. The next search in it builds it again, as the first one
 * did - in one to three seconds.
 */
export const DOCS_INDEX_IDLE_MS: number = 30 * 60 * 1000;
// How often the indexes kept are looked over for ones nobody has searched in a while.
const IDLE_CHECK_MS: number = 5 * 60 * 1000;
// How much more a page named exactly what is asked counts (DocsAIReader.rank).
const EXACT_NAME_BOOST: number = 1.5;
// What a page's name counts for when the question asks about none of its other words (DocsAIReader.rank).
const NAME_SHARE_FLOOR: number = 0.75;
const namesAsAsked: WeakMap<AIDocsIndexedPage, string> = new WeakMap();
const FENCE_LINE: RegExp = /^\s*(```|~~~)/;
const HEADING_LINE: RegExp = /^(#{2,3})\s+(.+?)\s*#*\s*$/;
const DOCS_PAGE: RegExp = /^[a-z0-9-]+(\/[a-z0-9-]+)*$/;

/*
 * Words a question is phrased with rather than about, in English: left out
 * of every page and every question, whatever its language. Another
 * language's are left out of a question only (DOCS_SEARCH_QUESTION_WORDS).
 */
const QUESTION_WORDS: ReadonlySet<string> = new Set<string>([
  "a",
  "an",
  "and",
  "are",
  "be",
  "can",
  "do",
  "does",
  "for",
  "how",
  "i",
  "in",
  "is",
  "it",
  "me",
  "my",
  "of",
  "on",
  "or",
  "the",
  "there",
  "this",
  "that",
  "to",
  "we",
  "what",
  "when",
  "where",
  "which",
  "who",
  "why",
  "with",
  "you",
  "your",
]);

// Scripts written without spaces between words: read in pairs of characters.
const UNSPACED_SCRIPT: RegExp =
  /[\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}]/u;

interface CachedIndex {
  index: AIDocsLanguageIndex;
  // When it was built.
  at: number;
  // When it was last searched.
  usedAt: number;
}

const cache: Map<string, CachedIndex> = new Map();
// The builds under way, by language.
const building: Map<string, Promise<AIDocsLanguageIndex>> = new Map();
// Lets the indexes nobody searches go, while any is kept (DocsAIReader.releaseIdle).
let idleCheck: ReturnType<typeof setInterval> | null = null;

/*
 * A word as both a question and a page are compared by: lowercase, a
 * Latin-script word without its accents, and without one ending of
 * `language` (DOCS_SEARCH_WORD_ENDINGS), so "monitors" finds "monitor",
 * "paging" finds "paged", "Bereitschaftsplan" finds "Bereitschaftspläne",
 * Norwegian "nettstedet" finds "nettsted" and Russian "сайта" finds "сайт"
 * (#7875). A word of a script its language has no endings for is compared
 * as written: its marks are part of its letters (Devanagari's vowel
 * signs). Without a language, English's endings, as the index of a
 * language the docs do not have reads.
 */
const sortedEndings: WeakMap<DocsWordEndings, Array<string>> = new WeakMap();

const longestFirst: (forms: DocsWordEndings) => Array<string> = (
  forms: DocsWordEndings,
): Array<string> => {
  const cached: Array<string> | undefined = sortedEndings.get(forms);

  if (cached) {
    return cached;
  }

  const sorted: Array<string> = [
    ...forms.endings,
    ...Object.keys(forms.rewrites || {}),
  ].sort((a: string, b: string): number => {
    return Array.from(b).length - Array.from(a).length;
  });

  sortedEndings.set(forms, sorted);

  return sorted;
};

const hasOwn: (
  record: Readonly<Record<string, unknown>>,
  key: string,
) => boolean = (
  record: Readonly<Record<string, unknown>>,
  key: string,
): boolean => {
  return Object.prototype.hasOwnProperty.call(record, key);
};

/*
 * A word as one of the forms its language lists (DocsWordForms, #8335):
 * the stem it is read as, when the word is one of `forms.stems` itself or
 * with one of `forms.prefixes` before it and one of `forms.endings` after
 * it. Persian "بسازم" (may I make) is "ب", "ساز" and "م", so "ساخت".
 */
const readWordForm: (
  word: string,
  forms: DocsWordForms | undefined,
) => string | undefined = (
  word: string,
  forms: DocsWordForms | undefined,
): string | undefined => {
  if (!forms) {
    return undefined;
  }

  for (const prefix of ["", ...forms.prefixes]) {
    if (!word.startsWith(prefix)) {
      continue;
    }

    const rest: string = word.slice(prefix.length);

    for (const ending of ["", ...forms.endings]) {
      if (!rest.endsWith(ending) || rest.length === ending.length) {
        continue;
      }

      const stem: string = rest.slice(0, rest.length - ending.length);

      if (hasOwn(forms.stems, stem)) {
        return forms.stems[stem];
      }
    }
  }

  return undefined;
};

/*
 * A word of another script with `language`'s ending written onto it
 * (DocsWordEndings.writtenOnto): Korean "slack을" is "slack", read as a
 * Latin-script word is. Undefined for any other word.
 */
const stemWrittenOnto: (
  word: string,
  language?: string | undefined,
) => string | undefined = (
  word: string,
  language?: string | undefined,
): string | undefined => {
  const own: DocsWordEndings | undefined =
    language && hasOwn(DOCS_SEARCH_WORD_ENDINGS, language)
      ? DOCS_SEARCH_WORD_ENDINGS[language]
      : undefined;
  const written: RegExpExecArray | null = own?.writtenOnto?.exec(word) || null;

  if (!own || !written || !own.endings.includes(written[2]!)) {
    return undefined;
  }

  return stemDocsWord(written[1]!, language);
};

// `word` without the longest of its endings that may come off, or null for none.
const takeEndingOff: (word: string, forms: DocsWordEndings) => string | null = (
  word: string,
  forms: DocsWordEndings,
): string | null => {
  const length: number = Array.from(word).length;

  for (const ending of longestFirst(forms)) {
    const shortest: number = Math.max(
      forms.shortestStem,
      forms.longerStems?.[ending] || 0,
    );
    const before: string = word.slice(0, word.length - ending.length);

    if (
      word.endsWith(ending) &&
      length - Array.from(ending).length >= shortest &&
      !forms.keptAfter?.[ending]?.test(before)
    ) {
      return `${before}${forms.rewrites?.[ending] || ""}`;
    }
  }

  return null;
};

/*
 * The stems already read, by language. A word's stem depends only on the
 * word and its language, and reading one takes several passes over the
 * language's forms and endings (#8335), while a language's docs write
 * about a million words of some 15,000 to 52,000 different ones: an index
 * build read every word each time it was written, three times over a
 * page's body, and took most of a docs search's first answer in a
 * language. Each word is read once now. What is typed joins the words
 * read, so past STEM_MEMO_LIMIT, about twice the largest docs
 * vocabulary, a language's are read afresh.
 */
const STEM_MEMO_LIMIT: number = 100000;
const stemMemo: Map<string, Map<string, string>> = new Map();

export const stemDocsWord: (
  word: string,
  language?: string | undefined,
) => string = (word: string, language?: string | undefined): string => {
  const memoKey: string = language || "";
  let memo: Map<string, string> | undefined = stemMemo.get(memoKey);

  if (!memo) {
    memo = new Map<string, string>();
    stemMemo.set(memoKey, memo);
  }

  const known: string | undefined = memo.get(word);

  if (known !== undefined) {
    return known;
  }

  const stem: string = readDocsWordStem(word, language);

  if (memo.size >= STEM_MEMO_LIMIT) {
    memo.clear();
  }

  memo.set(word, stem);

  return stem;
};

// Lets the stems read for a language go, with its index (DocsAIReader.releaseIdle).
const forgetStems: (language: string) => void = (language: string): void => {
  stemMemo.delete(language);
};

// stemDocsWord's reading of a word it has not read before.
const readDocsWordStem: (
  word: string,
  language?: string | undefined,
) => string = (word: string, language?: string | undefined): string => {
  const forms: DocsWordEndings | null = getDocsWordEndings(word, language);

  if (!forms) {
    return stemWrittenOnto(word, language) ?? word;
  }

  const folded: string = LATIN_SCRIPT_WORD.test(word)
    ? word.normalize("NFKD").replace(/\p{M}/gu, "")
    : word;
  const asForm: string | undefined = readWordForm(folded, forms.forms);

  if (asForm !== undefined) {
    return asForm;
  }

  let stem: string = folded;
  let next: string | null = takeEndingOff(folded, forms);

  while (next !== null) {
    stem = next;
    // One ending, but for a language whose endings stack (DocsWordEndings.stacksEndings).
    next = forms.stacksEndings ? takeEndingOff(stem, forms) : null;

    if (next !== null && next.length >= stem.length) {
      next = null;
    }
  }

  stem = undouble(stem, forms);

  return readWordForm(stem, forms.forms) ?? stem;
};

const DOUBLED_CONSONANT_AT_END: RegExp = /([bcdfghjklmnpqrstvwxz])\1$/;
const DOUBLED_VOWEL_BEFORE_LAST: RegExp = /([aeou])\1([bcdfghjklmnpqrstvwxz])$/;

// A stem's doubled letters read as one (DocsWordEndings' undoubles), keeping it long enough.
const undouble: (stem: string, forms: DocsWordEndings) => string = (
  stem: string,
  forms: DocsWordEndings,
): string => {
  let undoubled: string = stem;

  if (forms.undoublesConsonants) {
    undoubled = undoubled.replace(DOUBLED_CONSONANT_AT_END, "$1");
  }

  if (forms.undoublesVowels) {
    undoubled = undoubled.replace(DOUBLED_VOWEL_BEFORE_LAST, "$1$2");
  }

  return undoubled.length >= forms.shortestStem ? undoubled : stem;
};

// What is typed or written, cut where a word ends - but not at a hyphen.
const NOT_A_WORD_OR_HYPHEN: RegExp = /[^\p{L}\p{M}\p{N}-]+/u;
const ONLY_DIGITS: RegExp = /^\p{N}+$/u;
// A hyphenated word of more parts than this (an id, a version) is not read joined.
const MOST_JOINED_PARTS: number = 4;
// Strip URLs before scanning for dotted config keys so hostnames do not bloat the index.
const URL_TEXT: RegExp = /https?:\/\/\S+/gi;
const SNAKE_IDENTIFIER: RegExp = /\b[a-z][a-z0-9]*(?:_[a-z0-9]+)+\b/g;
const DOTTED_IDENTIFIER: RegExp =
  /(?<![a-z0-9_./:-])[a-z][a-z0-9-]*(?:\.[a-z][a-z0-9-]*)+(?![a-z0-9_./-])/g;
const IGNORED_DOTTED_SUFFIXES: ReadonlySet<string> = new Set<string>([
  "com",
  "org",
  "net",
  "io",
  "edu",
  "gov",
  "png",
  "svg",
  "jpg",
  "jpeg",
  "gif",
  "webp",
  "ico",
]);
const MIN_CODE_IDENTIFIER_LENGTH: number = 3;
const MAX_CODE_IDENTIFIER_LENGTH: number = 80;

/*
 * Exact technical identifiers inside prose or fenced code blocks (#11893):
 * environment variables (`OTEL_EXPORTER_OTLP_ENDPOINT`), snake_case config
 * keys (`database_host`), and dotted Helm/OTel attribute paths
 * (`clickhouse.enabled`, `k8s.pod.name`, `resourceSpecs.enabled`).
 *
 * Emitted in lowercase alongside normal word tokens so searching an exact
 * env var or Helm key boosts the exact page defining it, while ordinary
 * prose searches stay identical.
 */
export const extractDocsCodeIdentifiers: (text: string) => Array<string> = (
  text: string,
): Array<string> => {
  if (!text || (!text.includes("_") && !text.includes("."))) {
    return [];
  }

  const normalized: string = text
    .normalize("NFKC")
    .replace(URL_TEXT, " ")
    .toLowerCase();
  const identifiers: Array<string> = [];

  for (const match of normalized.matchAll(SNAKE_IDENTIFIER)) {
    const token: string = match[0]!;
    if (
      token.length >= MIN_CODE_IDENTIFIER_LENGTH &&
      token.length <= MAX_CODE_IDENTIFIER_LENGTH
    ) {
      identifiers.push(token);
    }
  }

  for (const match of normalized.matchAll(DOTTED_IDENTIFIER)) {
    const token: string = match[0]!;
    if (
      token.length < MIN_CODE_IDENTIFIER_LENGTH ||
      token.length > MAX_CODE_IDENTIFIER_LENGTH
    ) {
      continue;
    }

    const parts: Array<string> = token.split(".");
    const lastPart: string = parts[parts.length - 1] || "";
    if (IGNORED_DOTTED_SUFFIXES.has(lastPart)) {
      continue;
    }

    identifiers.push(token);
  }

  return identifiers;
};

/*
 * The words of what was typed or written, as they come: each run of
 * letters and digits between spaces and punctuation, a hyphenated word
 * ("on-call") as one.
 */
export const splitDocsWords: (text: string) => Array<string> = (
  text: string,
): Array<string> => {
  return text
    .normalize("NFKC")
    .toLowerCase()
    .split(NOT_A_WORD_OR_HYPHEN)
    .filter((chunk: string): boolean => {
      return chunk.replace(/-/g, "").length > 0;
    });
};

/*
 * A hyphenated word is also read joined: "on-call" as "oncall",
 * "two-factor" as "twofactor", "Zwei-Faktor-Authentifizierung" as
 * "zweifaktor" and the rest. So "oncall" finds "on-call", and a synonym can
 * name the whole word ("pager" is "on-call") even where one of its parts
 * ("on") is too common to be a word of its own.
 */
const joinedWords: (
  parts: Array<string>,
  language?: string | undefined,
) => Array<string> = (
  parts: Array<string>,
  language?: string | undefined,
): Array<string> => {
  if (
    parts.length < 2 ||
    parts.length > MOST_JOINED_PARTS ||
    parts.some((part: string): boolean => {
      return UNSPACED_SCRIPT.test(part);
    }) ||
    parts.every((part: string): boolean => {
      return ONLY_DIGITS.test(part);
    })
  ) {
    return [];
  }

  const joined: Array<string> = [];

  for (let size: number = 2; size <= parts.length; size++) {
    for (let start: number = 0; start + size <= parts.length; start++) {
      joined.push(
        stemDocsWord(parts.slice(start, start + size).join(""), language),
      );
    }
  }

  return joined;
};

// The longest of `phrases` that `word` says at `at`.
const phraseAt: (
  word: string,
  at: number,
  phrases: ReadonlyArray<string>,
) => string | undefined = (
  word: string,
  at: number,
  phrases: ReadonlyArray<string>,
): string | undefined => {
  return phrases.find((candidate: string): boolean => {
    return word.startsWith(candidate, at);
  });
};

/*
 * A word of what was typed without the question words written into it,
 * for a language written without spaces (getDocsSearchQuestionPhrases):
 * "如何监控我的网站" is "监控" and "网站", and
 * "ウェブサイトを監視するにはどうすればいいですか" is "ウェブサイト" and "監視".
 * Nothing when it is all question words; a word of a spaced language as
 * it is.
 */
export const cutQuestionWords: (
  word: string,
  language: string,
) => Array<string> = (word: string, language: string): Array<string> => {
  if (!UNSPACED_SCRIPT.test(word)) {
    return [word];
  }

  const phrases: ReadonlyArray<string> = getDocsSearchQuestionPhrases(language);
  const pieces: Array<string> = [];
  let piece: string = "";
  let at: number = 0;

  while (at < word.length) {
    const phrase: string | undefined = phraseAt(word, at, phrases);

    if (phrase) {
      if (piece) {
        pieces.push(piece);
      }
      piece = "";
      at += phrase.length;
      continue;
    }

    const character: string = String.fromCodePoint(word.codePointAt(at)!);
    piece += character;
    at += character.length;
  }

  if (piece) {
    pieces.push(piece);
  }

  return pieces;
};

/*
 * The words of a question without the ones it is phrased with in its
 * language (DOCS_SEARCH_QUESTION_WORDS, which the docs search box leaves
 * out too), each as typed: a whole word that is one is left out, and one
 * written without spaces is cut where they stand in it (cutQuestionWords).
 */
export const splitQuestionWords: (
  query: string,
  language: string,
) => Array<string> = (query: string, language: string): Array<string> => {
  const questionWords: ReadonlySet<string> =
    getDocsSearchQuestionWords(language);

  return splitDocsWords(query).flatMap((word: string): Array<string> => {
    return questionWords.has(foldDocsSearchWord(word))
      ? []
      : cutQuestionWords(word, language);
  });
};

/*
 * A question's words, without the ones it is phrased with in its language
 * (splitQuestionWords), and with a newcomer's words for what the docs say
 * otherwise, read into a question only, never into a page: "a text when my
 * site is down" is an SMS, "2fa" is two-factor authentication
 * (DOCS_SEARCH_SYNONYMS, the list docs search reads too). A synonym that
 * is a word's start ("vagt*") needs the docs' words to be read, so it is
 * left to rank. Each word loses its language's ending, as the index's do.
 */
export const tokenizeQueryForDocs: (
  query: string,
  language?: string | undefined,
) => Array<string> = (
  query: string,
  language?: string | undefined,
): Array<string> => {
  const resolved: string = language || DEFAULT_DOCS_LANGUAGE;
  const synonyms: Map<string, Array<DocsSearchSynonym>> = getDocsSearchSynonyms(
    resolved,
  );
  const particles: ReadonlySet<string> =
    getDocsSearchSeparableParticles(resolved);
  /*
   * A verb's first part (DOCS_SEARCH_SEPARABLE_PARTICLES) is read joined
   * to the verb (DocsAIReader.compoundsOf), never alone: Dutch "aan" in
   * "Hoe zet ik tweestapsverificatie aan?" is not looked for, as a
   * question's own words are not (#8698).
   */
  const words: Array<string> = splitQuestionWords(query, resolved).filter(
    (word: string): boolean => {
      return !particles.has(foldDocsSearchWord(word));
    },
  );
  const otherWords: Array<string> = words.flatMap(
    (word: string): Array<string> => {
      return (synonyms.get(foldDocsSearchWord(word)) || [])
        .filter((synonym: DocsSearchSynonym): boolean => {
          return !synonym.isWordStart;
        })
        .map((synonym: DocsSearchSynonym): string => {
          return synonym.words;
        });
    },
  );

  return Array.from(
    new Set<string>([
      ...tokenizeForDocs(words.join(" "), resolved),
      ...tokenizeForDocs(otherWords.join(" "), resolved),
    ]),
  );
};

/*
 * The two words a compound of `language` is joined from, where it marks
 * the joint (DocsWordEndings.compoundJoint), each read as a word is:
 * German "eskalationsregeln" is "eskal" and "regeln" (#8775). None for a
 * word that is no such compound.
 */
const compoundParts: (
  word: string,
  language?: string | undefined,
) => Array<string> = (
  word: string,
  language?: string | undefined,
): Array<string> => {
  const own: DocsWordEndings | undefined =
    language && hasOwn(DOCS_SEARCH_WORD_ENDINGS, language)
      ? DOCS_SEARCH_WORD_ENDINGS[language]
      : undefined;
  const joint: RegExpExecArray | null = own?.compoundJoint?.exec(word) || null;

  if (!joint) {
    return [];
  }

  return [stemDocsWord(joint[1]!, language), stemDocsWord(joint[2]!, language)];
};

/*
 * The words of a page, or of what was typed, as the index of `language`
 * compares them (stemDocsWord): English's question words left out
 * (QUESTION_WORDS), Chinese and Japanese read in pairs of characters, and
 * a hyphenated word also read joined.
 */
export const tokenizeForDocs: (
  text: string,
  language?: string | undefined,
) => Array<string> = (
  text: string,
  language?: string | undefined,
): Array<string> => {
  const terms: Array<string> = [];

  for (const chunk of splitDocsWords(text)) {
    const words: Array<string> = chunk
      .split("-")
      .filter((word: string): boolean => {
        return word.length > 0;
      });

    for (const word of words) {
      if (UNSPACED_SCRIPT.test(word)) {
        const characters: Array<string> = Array.from(word);

        if (characters.length === 1) {
          terms.push(word);
          continue;
        }

        for (let i: number = 0; i < characters.length - 1; i++) {
          terms.push(`${characters[i]}${characters[i + 1]}`);
        }
        continue;
      }

      if (word.length < 2 || QUESTION_WORDS.has(word)) {
        continue;
      }

      terms.push(
        stemDocsWord(word, language),
        ...compoundParts(word, language),
      );
    }

    terms.push(...joinedWords(words, language));
  }

  terms.push(...extractDocsCodeIdentifiers(text));

  return terms;
};

// How many times each of `terms` is written.
const countEach: (terms: Array<string>) => Map<string, number> = (
  terms: Array<string>,
): Map<string, number> => {
  const counts: Map<string, number> = new Map();

  for (const term of terms) {
    counts.set(term, (counts.get(term) || 0) + 1);
  }

  return counts;
};

const countTerms: (text: string, language: string) => Map<string, number> = (
  text: string,
  language: string,
): Map<string, number> => {
  return countEach(tokenizeForDocs(text, language));
};

const termSet: (text: string, language: string) => Set<string> = (
  text: string,
  language: string,
): Set<string> => {
  return new Set<string>(tokenizeForDocs(text, language));
};

// A component's own line, keeping what follows its name (a collapsible's title).
const COMPONENT_LINE: RegExp = /^:{3,}\s*[a-z-]*\s*/;
// A table's rule: "| --- | :---: |".
const TABLE_RULE: RegExp = /^\|?[\s:|-]*-[\s:|-]*\|?$/;
// What opens a line without being its words: a heading's marks, a quote, a callout's marker, a list's bullet, a tab.
const LINE_MARKER: RegExp =
  /^(?:#{1,6}\s+|>\s*(?:\[![A-Z]+\]\s*)?|[-*+]\s+|\d+[.)]\s+|@tab\s+)/;

/*
 * What a page or a section says, as plain text: fenced code, tables' rules
 * and components' own syntax left out, a collapsible's title kept, links
 * and emphasis read as their words.
 */
export const plainTextOfDocs: (markdown: string) => string = (
  markdown: string,
): string => {
  const lines: Array<string> = [];
  let inFence: boolean = false;

  for (const line of markdown.split("\n")) {
    if (FENCE_LINE.test(line)) {
      inFence = !inFence;
      continue;
    }

    const trimmed: string = line.trim();

    if (inFence || !trimmed || TABLE_RULE.test(trimmed)) {
      continue;
    }

    const text: string = trimmed
      .replace(COMPONENT_LINE, "")
      .replace(LINE_MARKER, "")
      .replace(/\|/g, " ");

    if (text.trim()) {
      lines.push(stripInlineMarkdown(text));
    }
  }

  return lines.join(" ").replace(/\s+/g, " ").trim();
};

/*
 * A page's address under /docs/<lang>/, from what the model may pass:
 * "monitor/website-monitor", "/docs/de/monitor/website-monitor#ssl" or a
 * full address. Null for anything that cannot be one.
 */
export const normalizeDocsPage: (value: string) => string | null = (
  value: string,
): string | null => {
  let page: string = value.trim();

  const docsAt: number = page.indexOf("/docs/");
  if (docsAt >= 0) {
    page = page.slice(docsAt + "/docs/".length);
  }

  page = page
    .split("#")[0]!
    .split("?")[0]!
    .replace(/^\/+|\/+$/g, "");

  const firstSegment: string = page.split("/")[0] || "";
  if (isSupportedDocsLanguage(firstSegment) && page.includes("/")) {
    page = page.slice(firstSegment.length + 1);
  }

  page = page.replace(/\.md$/, "");

  return DOCS_PAGE.test(page) ? page : null;
};

interface DocsCopy {
  markdown: string;
  language: string;
}

const readCopy: (
  page: string,
  language: string,
) => Promise<DocsCopy | null> = async (
  page: string,
  language: string,
): Promise<DocsCopy | null> => {
  for (const candidate of [language, DEFAULT_DOCS_LANGUAGE]) {
    const path: string = `${ContentPath}/${candidate}/${page}.md`;
    if (await LocalFile.doesFileExist(path)) {
      return { markdown: await LocalFile.read(path), language: candidate };
    }
  }
  return null;
};

// Every page the nav lists, by its address under /docs/<lang>/, with its group.
const getNavPages: () => Array<{
  page: string;
  link: NavLink;
  group: NavGroup;
}> = (): Array<{ page: string; link: NavLink; group: NavGroup }> => {
  const pages: Array<{ page: string; link: NavLink; group: NavGroup }> = [];
  const seen: Set<string> = new Set<string>();

  for (const group of DocsNav as Array<NavGroup>) {
    for (const link of group.links as Array<NavLink>) {
      if (!link.url.startsWith("/docs/")) {
        continue;
      }

      const page: string | null = normalizeDocsPage(link.url);

      if (page && !seen.has(page)) {
        seen.add(page);
        pages.push({ page, link, group });
      }
    }
  }

  return pages;
};

interface DocsBodySection {
  title: string;
  anchor: string;
  // The heading's own line, as written.
  heading: string;
  body: string;
}

/*
 * A page's body, line by line: the lines before its first heading, and
 * each h2 and h3 section with its heading's line and the lines under it up
 * to the next one. Every line of the body is in exactly one of them.
 */
const splitDocsBody: (markdown: string) => {
  before: string;
  sections: Array<DocsBodySection>;
} = (
  markdown: string,
): { before: string; sections: Array<DocsBodySection> } => {
  const before: Array<string> = [];
  const sections: Array<DocsBodySection> = [];
  let current: {
    title: string;
    anchor: string;
    heading: string;
    lines: Array<string>;
  } | null = null;
  let inFence: boolean = false;

  for (const line of markdown.split("\n")) {
    if (FENCE_LINE.test(line)) {
      inFence = !inFence;
    }

    const heading: RegExpMatchArray | null = inFence
      ? null
      : line.match(HEADING_LINE);

    if (heading) {
      if (current) {
        sections.push({
          title: current.title,
          anchor: current.anchor,
          heading: current.heading,
          body: current.lines.join("\n"),
        });
      }
      current = {
        title: heading[2]!.replace(/[`*_]/g, ""),
        anchor: slugifyMarkdownHeading(heading[2]!.trim()),
        heading: line,
        lines: [],
      };
      continue;
    }

    if (current) {
      current.lines.push(line);
    } else {
      before.push(line);
    }
  }

  if (current) {
    sections.push({
      title: current.title,
      anchor: current.anchor,
      heading: current.heading,
      body: current.lines.join("\n"),
    });
  }

  return { before: before.join("\n"), sections };
};

/*
 * A page's sections, h2 and h3, each with the words under it up to the
 * next one; the words before the first heading are not a section.
 */
export const splitDocsSections: (
  markdown: string,
) => Array<{ title: string; anchor: string; body: string }> = (
  markdown: string,
): Array<{ title: string; anchor: string; body: string }> => {
  return splitDocsBody(markdown).sections.map(
    (
      section: DocsBodySection,
    ): { title: string; anchor: string; body: string } => {
      return {
        title: section.title,
        anchor: section.anchor,
        body: section.body,
      };
    },
  );
};

/*
 * The Glossary's other names, each as a section that opens its term by
 * the term's English anchor (which the page answers in every language):
 * "Service Catalog (Service)", saying the term's definition. A copy that
 * is not the English page's shape gives the English names, as the Glossary
 * data does.
 */
const glossaryOtherNameSections: (
  language: string,
  markdown: string,
) => Promise<Array<DocsIndexSectionInput>> = async (
  language: string,
  markdown: string,
): Promise<Array<DocsIndexSectionInput>> => {
  const english: DocsCopy | null = await readCopy(
    GLOSSARY_PAGE,
    DEFAULT_DOCS_LANGUAGE,
  );

  if (!english) {
    return [];
  }

  const entries: Array<DocsGlossaryEntry> =
    parseGlossary(english.markdown, markdown, language) ||
    parseGlossary(english.markdown, english.markdown, DEFAULT_DOCS_LANGUAGE) ||
    [];

  return entries.flatMap(
    (entry: DocsGlossaryEntry): Array<DocsIndexSectionInput> => {
      return entry.alsoCalled.map((name: string): DocsIndexSectionInput => {
        const title: string = `${name} (${entry.term})`;

        return {
          title,
          anchor: entry.id,
          terms: countTerms(title, language),
          titleTerms: termSet(title, language),
          text: entry.definition,
          isOtherName: true,
        };
      });
    },
  );
};

export default class DocsAIReader implements AIDocsReader {
  /*
   * A language's index, built the first time it is asked for. Building
   * reads every page, which takes seconds, and the docs search box asks as
   * someone types (#6822): so requests that arrive while it builds share the
   * one build, and an index older than TTL_MS is still answered from while a
   * new one is built behind it. Only the very first search in a language
   * waits - and the first after DOCS_INDEX_IDLE_MS with none in it, whose
   * index was let go (releaseIdle).
   */
  public static async getIndex(language: string): Promise<AIDocsLanguageIndex> {
    const resolved: string = isSupportedDocsLanguage(language)
      ? language
      : DEFAULT_DOCS_LANGUAGE;
    const now: number = OneUptimeDate.getCurrentDate().getTime();
    const cached: CachedIndex | undefined = cache.get(resolved);

    if (cached) {
      cached.usedAt = now;

      if (now - cached.at >= TTL_MS) {
        DocsAIReader.buildOnce(resolved).catch((): void => {
          // The old index keeps answering; the next request tries again.
        });
      }
      return cached.index;
    }

    return DocsAIReader.buildOnce(resolved);
  }

  // One build per language at a time, kept when it is done.
  private static buildOnce(language: string): Promise<AIDocsLanguageIndex> {
    const pending: Promise<AIDocsLanguageIndex> | undefined =
      building.get(language);

    if (pending) {
      return pending;
    }

    const build: Promise<AIDocsLanguageIndex> = DocsAIReader.build(language)
      .then((index: AIDocsLanguageIndex): AIDocsLanguageIndex => {
        const now: number = OneUptimeDate.getCurrentDate().getTime();

        cache.set(language, {
          index,
          at: now,
          usedAt: cache.get(language)?.usedAt ?? now,
        });
        DocsAIReader.checkForIdle();
        return index;
      })
      .finally((): void => {
        building.delete(language);
      });

    building.set(language, build);

    return build;
  }

  /*
   * Lets go of every language's index nobody has searched in for
   * DOCS_INDEX_IDLE_MS, and the stems read for it (#8818): an index is a
   * few MB, but a server asked once in each of seventeen languages kept all
   * seventeen for as long as it ran. An index in use is never let go, so
   * languages searched in turn do not push each other out and build again
   * and again, as a bound on how many are kept would. The languages let go.
   */
  public static releaseIdle(): Array<string> {
    const now: number = OneUptimeDate.getCurrentDate().getTime();
    const released: Array<string> = [];

    for (const [language, cached] of cache) {
      if (now - cached.usedAt >= DOCS_INDEX_IDLE_MS) {
        cache.delete(language);
        forgetStems(language);
        released.push(language);
      }
    }

    if (cache.size === 0 && idleCheck) {
      clearInterval(idleCheck);
      idleCheck = null;
    }

    return released;
  }

  // Looks over the indexes kept every IDLE_CHECK_MS while there are any, without keeping the process up.
  private static checkForIdle(): void {
    if (idleCheck) {
      return;
    }

    idleCheck = setInterval((): void => {
      DocsAIReader.releaseIdle();
    }, IDLE_CHECK_MS);
    idleCheck.unref();
  }

  // The languages whose index is kept, in the order they were first built.
  public static getKeptLanguages(): Array<string> {
    return Array.from(cache.keys());
  }

  public static async build(language: string): Promise<AIDocsLanguageIndex> {
    const t: TranslateFn = makeT(language);
    const builder: DocsIndexBuilder = new DocsIndexBuilder(language);

    for (const navPage of getNavPages()) {
      const copy: DocsCopy | null = await readCopy(navPage.page, language);

      if (!copy) {
        continue;
      }

      const title: string = t(`navLinks.${navPage.link.title}`);
      const group: string = t(`navGroups.${navPage.group.title}`);
      const summary: DocsPageSummary = summarizeDocsPage(copy.markdown);
      const body: string = copy.markdown.split("\n").slice(1).join("\n");
      const parts: { before: string; sections: Array<DocsBodySection> } =
        splitDocsBody(body);
      /*
       * The body's words, with how often each is written and how many
       * there are: each line read once, as its section's, its heading's or
       * the lines' before the first heading. A word never runs from one
       * line to the next, so these are the words of the body read whole.
       */
      const bodyTerms: Map<string, number> = new Map();
      let bodyLength: number = 0;
      const readIntoBody: (text: string) => Array<string> = (
        text: string,
      ): Array<string> => {
        const words: Array<string> = tokenizeForDocs(text, language);

        for (const word of words) {
          bodyTerms.set(word, (bodyTerms.get(word) || 0) + 1);
        }

        bodyLength += words.length;

        return words;
      };

      readIntoBody(parts.before);

      const sections: Array<DocsIndexSectionInput> = parts.sections.map(
        (section: DocsBodySection): DocsIndexSectionInput => {
          readIntoBody(section.heading);

          return {
            title: section.title,
            anchor: section.anchor,
            terms: countEach(readIntoBody(section.body)),
            titleTerms: termSet(section.title, language),
            text: plainTextOfDocs(section.body),
          };
        },
      );

      if (navPage.page === GLOSSARY_PAGE) {
        sections.push(
          ...(await glossaryOtherNameSections(language, copy.markdown)),
        );
      }

      builder.addPage({
        page: navPage.page,
        title,
        group,
        summary: summary.description,
        language: copy.language,
        titleTerms: termSet(
          `${title} ${copy.markdown.split("\n")[0] || ""}`,
          language,
        ),
        groupTerms: termSet(group, language),
        summaryTerms: termSet(summary.description, language),
        headingTerms: termSet(
          summary.headings
            .map((heading: { text: string }): string => {
              return heading.text;
            })
            .join(" "),
          language,
        ),
        bodyTerms,
        bodyLength,
        sections,
        isGuide: navPage.link.isGuide === true,
      });
    }

    return builder.build();
  }

  /*
   * The words of a question as `index` reads them: tokenizeQueryForDocs'
   * words, a synonym that is a word's start as the docs' most used word it
   * starts ("vagt*" is "vagtpolitik"), and a word no page holds as the docs
   * word it spells with a wrong letter or two ("escalaton" is
   * "escalation"), when there is one.
   */
  public static readQuestion(
    index: AIDocsLanguageIndex,
    query: string,
  ): Array<string> {
    const synonyms: Map<
      string,
      Array<DocsSearchSynonym>
    > = getDocsSearchSynonyms(index.language);
    const wordStarts: Array<string> = splitDocsWords(query).flatMap(
      (word: string): Array<string> => {
        return (synonyms.get(foldDocsSearchWord(word)) || [])
          .filter((synonym: DocsSearchSynonym): boolean => {
            return synonym.isWordStart;
          })
          .flatMap((synonym: DocsSearchSynonym): Array<string> => {
            const start: string = foldDocsSearchWord(synonym.words);
            const used: Array<DocsVocabularyMatch> =
              index.vocabulary.startingWith(start, 1);

            return index.vocabulary.has(start)
              ? [start]
              : used.map((match: DocsVocabularyMatch): string => {
                  return match.term;
                });
          });
      },
    );

    const terms: Array<string> = tokenizeQueryForDocs(
      query,
      index.language,
    ).map((term: string): string => {
      if (index.documentFrequency.has(term)) {
        return term;
      }

      const near: Array<DocsVocabularyMatch> = index.vocabulary.near(
        term,
        getTypoAllowance(term),
        1,
      );

      return near[0] ? near[0].term : term;
    });

    return Array.from(
      new Set<string>([
        ...terms,
        ...wordStarts,
        ...DocsAIReader.compoundsOf(
          index,
          splitQuestionWords(query, index.language),
        ),
      ]),
    );
  }

  /*
   * The words `index` holds that two of a question's words make as one
   * (DOCS_SEARCH_COMPOUNDING_LANGUAGES): Swedish "övervaka" and "webbplats"
   * are "webbplatsövervakning", the name of Website Monitor's page, which
   * neither word is. Each pair is tried in either order - a question puts
   * the thing done before what it is done to, the name after - joined as
   * written and by the "s" that links them, each read without its ending
   * as the index's words are.
   */
  public static compoundsOf(
    index: AIDocsLanguageIndex,
    words: Array<string>,
  ): Array<string> {
    const particles: ReadonlySet<string> = getDocsSearchSeparableParticles(
      index.language,
    );
    const isCompounding: boolean = DOCS_SEARCH_COMPOUNDING_LANGUAGES.has(
      index.language,
    );

    if (!isCompounding && particles.size === 0) {
      return [];
    }

    const parts: Array<string> = Array.from(
      new Set<string>(
        words.filter((word: string): boolean => {
          return (
            LATIN_SCRIPT_WORD.test(word) &&
            (word.length >= 3 || particles.has(word))
          );
        }),
      ),
    );
    const found: Set<string> = new Set<string>();

    for (const first of parts) {
      const firstStem: string = stemDocsWord(first, index.language);

      for (const second of parts) {
        if (first === second) {
          continue;
        }

        /*
         * Where a language joins only a verb's first part to it
         * (DOCS_SEARCH_SEPARABLE_PARTICLES), the part comes first and the
         * verb after, as the docs write the verb whole: Dutch "uit" and
         * "nodig" are "uitnodig".
         */
        let joins: Array<string> = [];

        if (isCompounding) {
          joins = [
            `${first}${second}`,
            `${first}s${second}`,
            `${firstStem}${second}`,
            `${firstStem}s${second}`,
          ];
        } else if (particles.has(first) && !particles.has(second)) {
          joins = [
            `${first}${second}`,
            `${first}${stemDocsWord(second, index.language)}`,
          ];
        }

        for (const joined of joins) {
          const term: string = stemDocsWord(joined, index.language);

          if (index.documentFrequency.has(term)) {
            found.add(term);
          }
        }
      }
    }

    return Array.from(found);
  }

  /*
   * The pages that answer `query` best, best first, each with the section
   * that matched best. A page that holds none of its words is never one.
   */
  public static rank(
    index: AIDocsLanguageIndex,
    query: string,
    limit: number,
  ): Array<AIDocsSearchHit> {
    const queryTerms: Array<string> = DocsAIReader.readQuestion(index, query);

    if (queryTerms.length === 0) {
      return [];
    }

    const askedName: string = DocsAIReader.asAsked(query, index.language);
    const pageCount: number = index.pages.length;
    /*
     * How much a word's count in a page's body says (BM25): each more
     * time says less, and a long page - the upgrade notes - holding it a
     * few times says less than a short one about it.
     */
    const bodyWeight: (count: number, length: number) => number = (
      count: number,
      length: number,
    ): number => {
      if (count === 0) {
        return 0;
      }
      const lengthRatio: number = length / Math.max(1, index.averageBodyLength);
      return (2 * (count * 2.2)) / (count + 1.2 * (0.25 + 0.75 * lengthRatio));
    };
    // Each word of the question, read page by page as the pages are gone through (DocsTermReader).
    const readers: Array<DocsTermReader> = queryTerms.map(
      (term: string): DocsTermReader => {
        return new DocsTermReader(index.postings, term);
      },
    );
    // How much each word says: little for one most pages hold.
    const weights: Array<number> = queryTerms.map((term: string): number => {
      return Math.log(
        1 + pageCount / (1 + (index.documentFrequency.get(term) || 0)),
      );
    });

    const scored: Array<{ hit: AIDocsSearchHit; score: number }> = [];

    for (const page of index.pages) {
      // The question's words in the page's name (its titleTerms), and in the rest of it.
      let nameScore: number = 0;
      let score: number = 0;
      let matched: number = 0;
      let namedWords: number = 0;

      for (let word: number = 0; word < readers.length; word++) {
        const reader: DocsTermReader = readers[word]!;
        const fields: number = reader.pageFields(page.number);
        const bodyCount: number = reader.bodyCount(page.number);
        const nameTermScore: number = fields & IN_PAGE_TITLE ? 6 : 0;
        const termScore: number =
          (fields & IN_PAGE_HEADINGS ? 3 : 0) +
          (fields & IN_PAGE_SUMMARY ? 2 : 0) +
          (fields & IN_PAGE_GROUP ? 2 : 0) +
          bodyWeight(bodyCount, page.bodyLength);

        if (nameTermScore > 0) {
          namedWords++;
        }

        if (nameTermScore + termScore > 0) {
          matched++;
          nameScore += weights[word]! * nameTermScore;
          score += weights[word]! * termScore;
        }
      }

      if (matched === 0) {
        continue;
      }

      /*
       * A name counts for the share of it the question asks about: a
       * page named for that and little more is more about it. Russian
       * "Обзор страниц статуса" (Status Pages Overview) is two thirds
       * "страница статуса", "Ресурсы и группы страницы статуса" (Status
       * Page Resources and Groups) half, so "Как создать страницу
       * статуса?" finds the overview, which says how, first (#7875).
       */
      const nameWords: number = DocsAIReader.nameAsAsked(page, index.language)
        .split(" ")
        .filter(Boolean).length;
      nameScore *=
        NAME_SHARE_FLOOR +
        (1 - NAME_SHARE_FLOOR) *
          Math.min(1, namedWords / Math.max(1, nameWords));

      /*
       * A page that holds more of the question's words beats one that
       * repeats one of them, but its name is not cut for the words it
       * lacks: a page named for what the question asks about
       * ("Bereitschaftspläne" for "Wie richte ich einen Bereitschaftsplan
       * ein?") is that thing's page, even where it never says the
       * question's other words ("richte"), and pages that hold them all in
       * passing do not pass it (#7799).
       */
      score = nameScore + score * (0.25 + 0.75 * (matched / queryTerms.length));

      /*
       * A page named what is asked, and nothing more, beats one whose name
       * says it and more: read without their endings, Russian "Профили"
       * (Profiles) and "Монитор профилей" (Profiles Monitor) both hold
       * "профил" in their names (#7875). The name is read as a question
       * is, so "Votre compte" (Your account) asks for the page it names.
       */
      if (
        askedName &&
        DocsAIReader.nameAsAsked(page, index.language) === askedName
      ) {
        score *= EXACT_NAME_BOOST;
      }

      let bestSection: AIDocsIndexedSection | undefined = undefined;
      let bestSectionScore: number = 0;

      for (const section of page.sections) {
        let sectionScore: number = 0;
        for (let word: number = 0; word < readers.length; word++) {
          const reader: DocsTermReader = readers[word]!;

          sectionScore +=
            weights[word]! *
            ((reader.sectionFields(section.number) & IN_SECTION_TITLE ? 3 : 0) +
              Math.log2(1 + reader.sectionCount(section.number)));
        }
        if (sectionScore > bestSectionScore) {
          bestSectionScore = sectionScore;
          bestSection = section;
        }
      }

      scored.push({
        score,
        hit: {
          page: page.page,
          title: page.title,
          group: page.group,
          summary: page.summary,
          language: page.language,
          ...(bestSection
            ? {
                section: {
                  title: bestSection.title,
                  anchor: bestSection.anchor,
                },
              }
            : {}),
        },
      });
    }

    return scored
      .sort(
        (
          a: { hit: AIDocsSearchHit; score: number },
          b: { hit: AIDocsSearchHit; score: number },
        ): number => {
          return b.score - a.score || a.hit.page.localeCompare(b.hit.page);
        },
      )
      .slice(0, Math.max(1, limit))
      .map(
        (entry: { hit: AIDocsSearchHit; score: number }): AIDocsSearchHit => {
          return entry.hit;
        },
      );
  }

  // What a question asks for, as its words read (tokenizeQueryForDocs), in one order.
  private static asAsked(query: string, language: string): string {
    return Array.from(new Set<string>(tokenizeQueryForDocs(query, language)))
      .sort()
      .join(" ");
  }

  // A page's name as a question that asks for it reads (asAsked), worked out once.
  private static nameAsAsked(
    page: AIDocsIndexedPage,
    language: string,
  ): string {
    let name: string | undefined = namesAsAsked.get(page);

    if (name === undefined) {
      name = DocsAIReader.asAsked(page.title, language);
      namesAsAsked.set(page, name);
    }

    return name;
  }

  public async search(data: {
    query: string;
    language: string;
    limit: number;
  }): Promise<Array<AIDocsSearchHit>> {
    const index: AIDocsLanguageIndex = await DocsAIReader.getIndex(
      data.language,
    );
    return DocsAIReader.rank(index, data.query, data.limit);
  }

  public async readPage(data: {
    page: string;
    language: string;
  }): Promise<AIDocsPage | null> {
    const page: string | null = normalizeDocsPage(data.page);

    if (!page) {
      return null;
    }

    const navPage:
      | { page: string; link: NavLink; group: NavGroup }
      | undefined = getNavPages().find(
      (candidate: { page: string; link: NavLink; group: NavGroup }) => {
        return candidate.page === page;
      },
    );

    if (!navPage) {
      return null;
    }

    const language: string = isSupportedDocsLanguage(data.language)
      ? data.language
      : DEFAULT_DOCS_LANGUAGE;
    const copy: DocsCopy | null = await readCopy(page, language);

    if (!copy) {
      return null;
    }

    const t: TranslateFn = makeT(language);
    const markdown: string = DocsPlaceholders.render(
      copy.markdown.split("\n").slice(1).join("\n"),
      copy.language,
    );

    return {
      page,
      title: t(`navLinks.${navPage.link.title}`),
      group: t(`navGroups.${navPage.group.title}`),
      language: copy.language,
      markdown,
      sections: summarizeDocsPage(copy.markdown).headings.map(
        (heading: { text: string; anchor: string }): AIDocsSection => {
          return { title: heading.text, anchor: heading.anchor };
        },
      ),
    };
  }

  public static clearCache(): void {
    cache.clear();
    building.clear();

    if (idleCheck) {
      clearInterval(idleCheck);
      idleCheck = null;
    }
  }
}
