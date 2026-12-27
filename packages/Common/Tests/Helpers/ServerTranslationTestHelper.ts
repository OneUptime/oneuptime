import fs from "fs";
import path from "path";
import { withDateDisplayLanguage } from "../../Types/DateLanguage";
import {
  DEFAULT_READER_LANGUAGE,
  toReaderLanguage,
} from "../../Types/ReaderLanguage";
import { isRightToLeftLanguage } from "../../Types/ReadingDirection";
import {
  composedValue,
  createTranslator,
  isComposedValue,
  PluralTemplate,
  SAME_AS_ENGLISH_MARK,
  TemplateValue,
  TemplateValues,
  TextLookup,
  Translator,
} from "../../Types/Translator";

/*
 * Test helper reading the Rust server's locale files (`rust/locales/`) through
 * `Common/Types/Translator`, matching the former Node ServerTranslation API for
 * Common translation tests.
 */

const RUST_LOCALES_DIR: string = path.resolve(
  __dirname,
  "../../../../rust/locales",
);

function loadLocaleJson(fileName: string): Readonly<Record<string, string>> {
  return JSON.parse(
    fs.readFileSync(path.join(RUST_LOCALES_DIR, fileName), "utf8"),
  ) as Readonly<Record<string, string>>;
}

const LANGUAGE_CODES: ReadonlyArray<string> = [
  "en",
  "de",
  "fr",
  "es",
  "it",
  "pt",
  "nl",
  "da",
  "no",
  "sv",
  "ru",
  "ja",
  "ko",
  "zh-CN",
  "zh-TW",
  "hi",
  "fa",
  "ar",
];

export const SERVER_LOCALES: Readonly<
  Record<string, Readonly<Record<string, string>>>
> = Object.fromEntries(
  LANGUAGE_CODES.map(
    (code: string): [string, Readonly<Record<string, string>>] => {
      return [code, loadLocaleJson(`${code}.json`)];
    },
  ),
);

const SERVER_SAME_AS_ENGLISH: Readonly<Record<string, ReadonlyArray<string>>> =
  JSON.parse(
    fs.readFileSync(path.join(RUST_LOCALES_DIR, "SameAsEnglish.json"), "utf8"),
  ) as Readonly<Record<string, ReadonlyArray<string>>>;

const lookupIn: (
  code: string,
  dictionary: Readonly<Record<string, string>>,
) => TextLookup = (
  code: string,
  dictionary: Readonly<Record<string, string>>,
): TextLookup => {
  const listed: ReadonlyArray<string> = SERVER_SAME_AS_ENGLISH[code] || [];

  return (text: string): string | undefined => {
    if (typeof text !== "string") {
      return undefined;
    }

    if (Object.prototype.hasOwnProperty.call(dictionary, text)) {
      return dictionary[text];
    }

    if (!text.endsWith(SAME_AS_ENGLISH_MARK)) {
      return undefined;
    }

    const key: string = text.slice(0, -SAME_AS_ENGLISH_MARK.length);

    return listed.includes(key) &&
      Object.prototype.hasOwnProperty.call(dictionary, key)
      ? dictionary[key]
      : undefined;
  };
};

const translators: Map<string, Translator> = new Map<string, Translator>();

export const FIRST_STRONG_ISOLATE: string = "\u2068";
export const POP_DIRECTIONAL_ISOLATE: string = "\u2069";

const LINK_VALUE_REGEX: RegExp = /^(https?|mailto):/i;

const isolate: (text: string) => string = (text: string): string => {
  if (typeof text !== "string") {
    return "";
  }

  return text && !LINK_VALUE_REGEX.test(text)
    ? `${FIRST_STRONG_ISOLATE}${text}${POP_DIRECTIONAL_ISOLATE}`
    : text;
};

const isolatedValue: (value: TemplateValue) => TemplateValue = (
  value: TemplateValue,
): TemplateValue => {
  if (typeof value === "string") {
    return isolate(value);
  }

  if (isComposedValue(value)) {
    return composedValue((translator: Translator): string => {
      const composed: unknown = value.compose(translator);

      return isolate(
        typeof composed === "string"
          ? composed
          : composed === undefined || composed === null
            ? ""
            : String(composed),
      );
    });
  }

  return value;
};

const isolatedValues: (values: TemplateValues) => TemplateValues = (
  values: TemplateValues,
): TemplateValues => {
  const result: TemplateValues = {};

  if (!values || typeof values !== "object") {
    return result;
  }

  for (const key of Object.keys(values)) {
    result[key] = isolatedValue(values[key] as TemplateValue);
  }

  return result;
};

const isolatingValues: (translator: Translator) => Translator = (
  translator: Translator,
): Translator => {
  return {
    ...translator,
    translateTemplate: (
      template: string,
      values: TemplateValues = {},
    ): string => {
      if (typeof template !== "string") {
        return "";
      }

      return translator.translateTemplate(
        template,
        translator.hasTranslation(template) ? isolatedValues(values) : values,
      );
    },
    translatePlural: (
      template: PluralTemplate,
      count: number,
      values: TemplateValues = {},
    ): string => {
      if (!template || typeof template !== "object") {
        return "";
      }

      return translator.translatePlural(
        template,
        count,
        typeof template.other === "string" &&
          translator.hasTranslation(template.other)
          ? isolatedValues(values)
          : values,
      );
    },
  };
};

export interface ServerTranslatorOptions {
  readByAPerson?: boolean | undefined;
}

export const getServerTranslator: (
  language?: string | null | undefined,
  options?: ServerTranslatorOptions,
) => Translator = (
  language?: string | null | undefined,
  options?: ServerTranslatorOptions,
): Translator => {
  const code: string = toReaderLanguage(language);
  const drawsOnPage: boolean = Boolean(options?.readByAPerson);
  const cacheKey: string = drawsOnPage ? `${code}|read` : code;
  const cached: Translator | undefined = translators.get(cacheKey);

  if (cached) {
    return cached;
  }

  const dictionary: Readonly<Record<string, string>> | undefined =
    SERVER_LOCALES[code];

  const lookingUp: Translator =
    code === DEFAULT_READER_LANGUAGE || !dictionary
      ? createTranslator(undefined, DEFAULT_READER_LANGUAGE, { drawsOnPage })
      : createTranslator(lookupIn(code, dictionary), code, { drawsOnPage });

  const translator: Translator = isRightToLeftLanguage(code)
    ? isolatingValues(lookingUp)
    : lookingUp;

  translators.set(cacheKey, translator);

  return translator;
};

export const getRecordWordsTranslator: (
  language?: string | null | undefined,
) => Translator | undefined = (
  language?: string | null | undefined,
): Translator | undefined => {
  const code: string = toReaderLanguage(language);
  const dictionary: Readonly<Record<string, string>> | undefined =
    SERVER_LOCALES[code];

  if (code === DEFAULT_READER_LANGUAGE || !dictionary) {
    return undefined;
  }

  return createTranslator(lookupIn(code, dictionary), code);
};

export const writeInLanguage: <T>(
  language: string | null | undefined,
  work: (translator: Translator) => T,
) => T = <T>(
  language: string | null | undefined,
  work: (translator: Translator) => T,
): T => {
  const code: string = toReaderLanguage(language);
  const translator: Translator = getServerTranslator(code);

  return withDateDisplayLanguage(code, (): T => {
    return work(translator);
  });
};
