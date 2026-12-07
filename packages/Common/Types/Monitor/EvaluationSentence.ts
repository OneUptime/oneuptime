import OneUptimeDate from "../Date";
import { inEnglishDates, withDateDisplayLanguage } from "../DateLanguage";
import { currentEvaluationTemplate } from "./RetiredEvaluationTemplates";
import {
  composedValue,
  createTranslator,
  PluralTemplate,
  TemplateValue,
  TemplateValues,
  translatableTerm,
  Translator,
} from "../Translator";

/*
 * A SENTENCE THE MONITOR ENGINE WRITES, FOR EACH READER TO READ IN THEIR
 * LANGUAGE (issue #6542).
 *
 * What a check found - "Response Status Code was 200, at or above the 200
 * threshold.", "Probe agreement reached: 3/3 probes agree" - is written on
 * the server, once, and read on the monitor's and the incident's pages by
 * everyone on the team, each in the Dashboard language they picked. So it
 * cannot be written in a reader's language when it is stored. It is stored
 * twice instead: as the English text it always was (`message`, `title` -
 * what emails, chat messages, the API and older Dashboards read) and as
 * this, the sentence it was filled from: the English template with its
 * {{placeholders}} - the key the Dashboard's locale files word it under -
 * and its values. The Dashboard words it again with the reader's
 * Translator (wordEvaluationSentence), so a reader in Chinese reads it in
 * Chinese, and a sentence their language has not worded yet reads in
 * English, whole.
 *
 * A value is one of:
 *
 *   - text or a number, put in as it is: a status code, a threshold with its
 *     unit, a header's name, a probe's name;
 *   - a term ({ term }): a word of OneUptime's the reader's language words -
 *     a check's name ("Response Status Code"), "true";
 *   - a time ({ time }, an ISO date): written in the reader's language and
 *     time zone where it is read, and as the server always wrote it in the
 *     English;
 *   - a part: a sentence of its own, worded with the sentence it is in
 *     ("{{observation}}, {{comparison}}."), so the whole sentence is in one
 *     language.
 *
 * A count-dependent sentence carries its one form (`one`) and the count
 * that picks the form (`count`); `template` is its general form.
 *
 * Plain data only: it round-trips through jsonb, and the Dashboard, the
 * server and the mobile app all read it. A stored value is checked before
 * it is read (isEvaluationSentence): anything that is not one is ignored,
 * and the English beside it is shown.
 */

export interface EvaluationTerm {
  term: string;
  /*
   * Cased for the middle of a sentence in the sentence's language: "using
   * all values" in English, "mit Durchschnitt" in German.
   */
  inSentence?: boolean | undefined;
}

export interface EvaluationTime {
  // An ISO date.
  time: string;
}

export type EvaluationSentenceValue =
  | string
  | number
  | EvaluationTerm
  | EvaluationTime
  | EvaluationSentence;

export interface EvaluationSentence {
  // The English sentence with {{placeholders}}: the translation key.
  template: string;
  values?: Record<string, EvaluationSentenceValue> | undefined;
  // A count-dependent sentence's one form; `template` is its other form.
  one?: string | undefined;
  // The count that picks a count-dependent sentence's form.
  count?: number | undefined;
}

// How deep parts may nest, and how many values a sentence may hold.
const MAX_DEPTH: number = 8;
const MAX_WORD_DEPTH: number = 32;
const MAX_VALUES: number = 32;
// A stored template or value longer than this is not one OneUptime wrote.
const MAX_TEMPLATE_LENGTH: number = 1000;
const MAX_VALUE_LENGTH: number = 10000;

/*
 * A sentence of the engine's own, ready to store. Its template is a
 * literal at the call, which the Dashboard's string extractor reads as a
 * translation key (scripts/i18n/ExtractStrings.ts reads translatableSentence
 * calls in the files it lists).
 */
export const translatableSentence: (
  template: string,
  values?: Record<string, EvaluationSentenceValue> | undefined,
) => EvaluationSentence = (
  template: string,
  values?: Record<string, EvaluationSentenceValue> | undefined,
): EvaluationSentence => {
  const safeTemplate: string = typeof template === "string" ? template : "";

  return isPlainObject(values) && Object.keys(values).length > 0
    ? { template: safeTemplate, values: values }
    : { template: safeTemplate };
};

/*
 * A count-dependent sentence: `forms` as a PluralTemplate whose forms are
 * marked with translationKey(), so the extractor reads them as a plural.
 */
export const translatablePluralSentence: (
  forms: PluralTemplate,
  count: number,
  values?: Record<string, EvaluationSentenceValue> | undefined,
) => EvaluationSentence = (
  forms: PluralTemplate,
  count: number,
  values?: Record<string, EvaluationSentenceValue> | undefined,
): EvaluationSentence => {
  const other: string = typeof forms?.other === "string" ? forms.other : "";
  const one: string = typeof forms?.one === "string" ? forms.one : "";

  return {
    ...translatableSentence(other, values),
    one: one,
    count: count,
  };
};

// A word the reader's language words: a check's name, "true".
export const evaluationTerm: (
  text: string,
  options?: { inSentence?: boolean | undefined } | undefined,
) => EvaluationTerm = (
  text: string,
  options?: { inSentence?: boolean | undefined } | undefined,
): EvaluationTerm => {
  const term: string =
    typeof text === "string"
      ? text
      : text === undefined || text === null
        ? ""
        : String(text);

  return options?.inSentence
    ? { term: term, inSentence: true }
    : { term: term };
};

// A time, written where the sentence is read.
export const evaluationTime: (date: Date | string) => EvaluationTime = (
  date: Date | string,
): EvaluationTime => {
  return { time: OneUptimeDate.fromString(date).toISOString() };
};

const isPlainObject: (value: unknown) => value is Record<string, unknown> = (
  value: unknown,
): value is Record<string, unknown> => {
  return typeof value === "object" && value !== null && !Array.isArray(value);
};

export const isEvaluationTerm: (value: unknown) => value is EvaluationTerm = (
  value: unknown,
): value is EvaluationTerm => {
  return (
    isPlainObject(value) &&
    typeof value["term"] === "string" &&
    value["term"].length <= MAX_VALUE_LENGTH &&
    (value["inSentence"] === undefined ||
      typeof value["inSentence"] === "boolean")
  );
};

export const isEvaluationTime: (value: unknown) => value is EvaluationTime = (
  value: unknown,
): value is EvaluationTime => {
  return (
    isPlainObject(value) &&
    typeof value["time"] === "string" &&
    value["time"].length <= 64 &&
    !Number.isNaN(new Date(value["time"]).getTime())
  );
};

const isSentenceAtDepth: (value: unknown, depth: number) => boolean = (
  value: unknown,
  depth: number,
): boolean => {
  if (depth > MAX_DEPTH || !isPlainObject(value)) {
    return false;
  }

  const template: unknown = value["template"];

  if (
    typeof template !== "string" ||
    template.length === 0 ||
    template.length > MAX_TEMPLATE_LENGTH
  ) {
    return false;
  }

  const one: unknown = value["one"];
  const count: unknown = value["count"];

  if (
    one !== undefined &&
    (typeof one !== "string" || one.length > MAX_TEMPLATE_LENGTH)
  ) {
    return false;
  }

  if (
    count !== undefined &&
    (typeof count !== "number" || !Number.isFinite(count))
  ) {
    return false;
  }

  // A one form and its count come together, or not at all.
  if ((one === undefined) !== (count === undefined)) {
    return false;
  }

  const values: unknown = value["values"];

  if (values === undefined) {
    return true;
  }

  if (!isPlainObject(values)) {
    return false;
  }

  const keys: Array<string> = Object.keys(values);

  if (keys.length > MAX_VALUES) {
    return false;
  }

  return keys.every((key: string): boolean => {
    const item: unknown = values[key];

    if (typeof item === "string") {
      return item.length <= MAX_VALUE_LENGTH;
    }

    if (typeof item === "number") {
      return Number.isFinite(item);
    }

    return (
      isEvaluationTerm(item) ||
      isEvaluationTime(item) ||
      isSentenceAtDepth(item, depth + 1)
    );
  });
};

/*
 * Whether a stored value is a sentence this build can word: a template,
 * values of the kinds above, parts no deeper than MAX_DEPTH. Anything else
 * - a record from a newer build, a value written by hand - is not, and the
 * English stored beside it is shown instead.
 */
export const isEvaluationSentence: (
  value: unknown,
) => value is EvaluationSentence = (
  value: unknown,
): value is EvaluationSentence => {
  return isSentenceAtDepth(value, 0);
};

/*
 * How a time is written in a sentence: by the server, in the server's own
 * format (as the engine always wrote it); by the Dashboard, in the reader's
 * time zone and 12/24-hour choice.
 */
export type EvaluationTimeWriter = (date: Date) => string;

const writeTimeAsTheServerDoes: EvaluationTimeWriter = (date: Date): string => {
  return OneUptimeDate.getDateAsLocalFormattedString(date);
};

export interface WordEvaluationSentenceOptions {
  writeTime?: EvaluationTimeWriter | undefined;
}

const isSentenceLike: (value: unknown) => value is EvaluationSentence = (
  value: unknown,
): value is EvaluationSentence => {
  return isPlainObject(value) && typeof value["template"] === "string";
};

const toTemplateValue: (
  value: unknown,
  options: WordEvaluationSentenceOptions,
  seen: Set<EvaluationSentence>,
  depth: number,
) => TemplateValue = (
  value: unknown,
  options: WordEvaluationSentenceOptions,
  seen: Set<EvaluationSentence>,
  depth: number,
): TemplateValue => {
  if (value === undefined || value === null) {
    return "";
  }

  if (typeof value === "string") {
    return value;
  }

  if (typeof value === "number" || typeof value === "boolean") {
    return String(value);
  }

  if (isEvaluationTerm(value)) {
    return translatableTerm(value.term, {
      inSentence: Boolean(value.inSentence),
    });
  }

  if (isEvaluationTime(value)) {
    const writeTime: EvaluationTimeWriter =
      options.writeTime || writeTimeAsTheServerDoes;
    const date: Date = new Date(value.time);

    /*
     * In the sentence's language: the reader's when it is worded in theirs,
     * English when it is not ("Checked vor 5 Stunden" never happens).
     */
    return composedValue((translator: Translator): string => {
      return translator.language === "en"
        ? inEnglishDates((): string => {
            return writeTime(date);
          })
        : withDateDisplayLanguage(translator.language, (): string => {
            return writeTime(date);
          });
    });
  }

  if (isSentenceLike(value)) {
    const part: EvaluationSentence = value;

    return composedValue((translator: Translator): string => {
      return wordEvaluationSentenceAtDepth(
        part,
        translator,
        options,
        seen,
        depth + 1,
      );
    });
  }

  /*
   * A term or time object that did not pass full validation (for instance a
   * term with a missing or oversized string, or an unparseable time) is
   * handled as that kind rather than falling through to sentence recursion.
   */
  if (isPlainObject(value) && "term" in value) {
    const rawTerm: unknown = value["term"];
    const term: string =
      typeof rawTerm === "string"
        ? rawTerm
        : rawTerm === undefined || rawTerm === null
          ? ""
          : String(rawTerm);

    return translatableTerm(term, {
      inSentence: Boolean(value["inSentence"]),
    });
  }

  if (isPlainObject(value) && "time" in value) {
    return typeof value["time"] === "string" ? value["time"] : "";
  }

  return "";
};

const wordEvaluationSentenceAtDepth: (
  sentence: EvaluationSentence,
  translator: Translator,
  options: WordEvaluationSentenceOptions,
  seen: Set<EvaluationSentence>,
  depth: number,
) => string = (
  sentence: EvaluationSentence,
  translator: Translator,
  options: WordEvaluationSentenceOptions,
  seen: Set<EvaluationSentence>,
  depth: number,
): string => {
  if (
    !isSentenceLike(sentence) ||
    depth > MAX_WORD_DEPTH ||
    seen.has(sentence)
  ) {
    return "";
  }

  seen.add(sentence);

  try {
    const values: TemplateValues = {};
    const rawValues: Record<string, EvaluationSentenceValue> | undefined =
      isPlainObject(sentence.values) ? sentence.values : undefined;

    if (rawValues) {
      for (const key of Object.keys(rawValues)) {
        values[key] = toTemplateValue(rawValues[key], options, seen, depth);
      }
    }

    if (
      typeof sentence.one === "string" &&
      typeof sentence.count === "number" &&
      Number.isFinite(sentence.count)
    ) {
      return translator.translatePlural(
        { one: sentence.one, other: sentence.template },
        sentence.count,
        {
          // The count as the engine wrote it, like every other number here.
          count: String(sentence.count),
          ...values,
        },
      );
    }

    return translator.translateTemplate(
      hasWords(sentence.template)
        ? sentence.template
        : punctuateWordlessTemplate(sentence.template, translator.language),
      values,
    );
  } finally {
    seen.delete(sentence);
  }
};

/*
 * The sentence in `translator`'s language: wholly in it when it words the
 * template, else wholly in English. Numbers are written as stored: they are
 * the engine's own ("200", "1.5 sec"), as the English text has them.
 */
export function wordEvaluationSentence(
  sentence: EvaluationSentence,
  translator: Translator,
  options: WordEvaluationSentenceOptions = {},
): string {
  return wordEvaluationSentenceAtDepth(
    sentence,
    translator,
    options,
    new Set<EvaluationSentence>(),
    0,
  );
}

/*
 * How a language writes the punctuation OneUptime's wordless templates put
 * between their parts ("{{observation}}, {{comparison}}."). Such a template
 * belongs to no language, so no locale words it: its commas and full stop
 * are written here the way the sentence's language writes them - "响应状态码为
 * 503，高于阈值 499。", never "503, 高于阈值 499." Languages not listed write
 * them as English does.
 */
const WORDLESS_PUNCTUATION: Readonly<
  Record<string, ReadonlyArray<[string, string]>>
> = {
  zh: [
    [", ", "，"],
    ["; ", "；"],
    [".", "。"],
  ],
  ja: [
    [", ", "、"],
    ["; ", "；"],
    [".", "。"],
  ],
  ar: [
    [", ", "، "],
    ["; ", "؛ "],
  ],
  fa: [
    [", ", "، "],
    ["; ", "؛ "],
  ],
};

const punctuateWordlessTemplate: (
  template: string,
  language: string,
) => string = (template: string, language: string): string => {
  if (typeof template !== "string") {
    return "";
  }

  const baseLanguage: string = (typeof language === "string" ? language : "")
    .split(/[-_]/)[0]!
    .toLowerCase();
  const marks: ReadonlyArray<[string, string]> | undefined =
    WORDLESS_PUNCTUATION[baseLanguage];

  if (!marks) {
    return template;
  }

  // Only the template's own text: a placeholder's name is left as it is.
  return template
    .split(/(\{\{\s*[\w.]+\s*\}\})/)
    .map((part: string, index: number): string => {
      if (index % 2 === 1) {
        return part;
      }

      return marks.reduce((text: string, [from, to]: [string, string]) => {
        return text.split(from).join(to);
      }, part);
    })
    .join("");
};

let englishTranslator: Translator | null = null;

const getEnglishTranslator: () => Translator = (): Translator => {
  if (!englishTranslator) {
    englishTranslator = createTranslator(undefined, "en");
  }

  return englishTranslator;
};

/*
 * The sentence in English, as the server stores it beside the sentence:
 * the text every reader without a translation, every email and every chat
 * message reads.
 */
export function englishOfEvaluationSentence(
  sentence: EvaluationSentence,
): string {
  return wordEvaluationSentence(sentence, getEnglishTranslator());
}

const PLACEHOLDER: RegExp = /\{\{\s*[\w.]+\s*\}\}/g;
const LETTER: RegExp = /\p{L}/u;

// Whether a template has words of its own, besides its placeholders.
const hasWords: (template: string) => boolean = (template: string): boolean => {
  if (typeof template !== "string") {
    return false;
  }

  return LETTER.test(template.replace(PLACEHOLDER, ""));
};

const isWhollyWordedAtDepth: (
  sentence: EvaluationSentence,
  translator: Translator,
  seen: Set<EvaluationSentence>,
  depth: number,
) => boolean = (
  sentence: EvaluationSentence,
  translator: Translator,
  seen: Set<EvaluationSentence>,
  depth: number,
): boolean => {
  if (
    !isSentenceLike(sentence) ||
    depth > MAX_WORD_DEPTH ||
    seen.has(sentence)
  ) {
    return false;
  }

  if (
    hasWords(sentence.template) &&
    !translator.hasTranslation(sentence.template)
  ) {
    return false;
  }

  if (!isPlainObject(sentence.values)) {
    return true;
  }

  seen.add(sentence);

  try {
    const rawValues: Record<string, EvaluationSentenceValue> = sentence.values;

    return Object.keys(rawValues).every((key: string): boolean => {
      const value: unknown = rawValues[key];

      if (
        value === undefined ||
        value === null ||
        typeof value === "string" ||
        typeof value === "number" ||
        typeof value === "boolean" ||
        isEvaluationTerm(value) ||
        isEvaluationTime(value)
      ) {
        return true;
      }

      if (isSentenceLike(value)) {
        return isWhollyWordedAtDepth(value, translator, seen, depth + 1);
      }

      return false;
    });
  } finally {
    seen.delete(sentence);
  }
};

/*
 * Whether `translator` words every sentence of `sentence`: the sentence
 * itself and each part in it. One that has words its language has not
 * worded yet makes the whole sentence English: a Chinese sentence never
 * holds an English clause. A template without words of its own ("{{a}},
 * {{b}}.") belongs to no language and does not count.
 *
 * A count-dependent sentence is worded under its general form, its key:
 * a language's other forms are stored beside it ("…_one", "…_few"), and a
 * language with one form only - Chinese, Japanese - has none of them.
 */
export function isWhollyWorded(
  sentence: EvaluationSentence,
  translator: Translator,
): boolean {
  return isWhollyWordedAtDepth(
    sentence,
    translator,
    new Set<EvaluationSentence>(),
    0,
  );
}

const withCurrentTemplatesAtDepth: (
  sentence: EvaluationSentence,
  seen: Set<EvaluationSentence>,
  depth: number,
) => EvaluationSentence = (
  sentence: EvaluationSentence,
  seen: Set<EvaluationSentence>,
  depth: number,
): EvaluationSentence => {
  if (
    !isSentenceLike(sentence) ||
    depth > MAX_WORD_DEPTH ||
    seen.has(sentence)
  ) {
    return sentence;
  }

  const template: string = currentEvaluationTemplate(sentence.template);
  let values: Record<string, EvaluationSentenceValue> | undefined =
    sentence.values;

  if (isPlainObject(sentence.values)) {
    seen.add(sentence);

    try {
      const rawValues: Record<string, EvaluationSentenceValue> =
        sentence.values;

      for (const key of Object.keys(rawValues)) {
        const value: unknown = rawValues[key];

        if (!isSentenceLike(value)) {
          continue;
        }

        const current: EvaluationSentence = withCurrentTemplatesAtDepth(
          value,
          seen,
          depth + 1,
        );

        if (current !== value) {
          values = { ...(values || {}), [key]: current };
        }
      }
    } finally {
      seen.delete(sentence);
    }
  }

  if (template === sentence.template && values === sentence.values) {
    return sentence;
  }

  return { ...sentence, template: template, values: values };
};

/*
 * A stored sentence as this build words it: each template the engine has
 * since reworded - in the sentence and in every part of it - replaced by
 * the one in its place (RetiredEvaluationTemplates), its values as stored.
 * A sentence with no retired template is returned as it is.
 */
export function withCurrentTemplates(
  sentence: EvaluationSentence,
): EvaluationSentence {
  return withCurrentTemplatesAtDepth(
    sentence,
    new Set<EvaluationSentence>(),
    0,
  );
}

/*
 * A stored sentence in the reader's language, or `english` - the text
 * stored beside it - when there is none, or none this build can read. A
 * sentence the reader's language words only in part reads in English,
 * whole (isWhollyWorded). One written before a template it holds was
 * reworded reads in the current words (withCurrentTemplates).
 */
export function wordStoredEvaluationText(data: {
  english: string;
  sentence: unknown;
  translator: Translator;
  options?: WordEvaluationSentenceOptions | undefined;
}): string {
  if (!isEvaluationSentence(data.sentence)) {
    return data.english;
  }

  try {
    const sentence: EvaluationSentence = withCurrentTemplates(data.sentence);

    /*
     * English, when the reader's language does not word all of it - with
     * its times still written where it is read (the reader's time zone).
     */
    const translator: Translator = isWhollyWorded(sentence, data.translator)
      ? data.translator
      : getEnglishTranslator();

    return wordEvaluationSentence(sentence, translator, data.options || {});
  } catch {
    return data.english;
  }
}
