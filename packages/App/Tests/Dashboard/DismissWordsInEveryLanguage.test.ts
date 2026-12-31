// UX rule: Docs/ux/README.md#in-every-language
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import {
  LOCALES_DIRECTORY,
  TRANSLATED_LOCALES,
} from "../../FeatureSet/Dashboard/scripts/i18n/LocaleFiles";
import {
  LABELS_DRAWN_BY_OWN_KEY,
  drawnDashboardLabel,
  drawnLabelOnPage,
} from "../FeatureSet/Docs/DocsDashboardLabels";
import {
  CONTENT_DIR,
  TRANSLATED_LANGUAGES,
} from "../FeatureSet/Docs/DocsContentSupport";

/*
 * TO DISMISS IS ONE VERB, FROM THE BUTTON TO THE STATUS (#22202).
 *
 * "Dismiss" is two things. It puts a notice, a hint or a message away for
 * the person reading, and most languages word that as their Hide: German
 * "Ausblenden", Japanese 非表示. And it is the answer "no" to what OneUptime
 * proposes or has found - a saving, an insight, a suggested check - which
 * holds for the whole project, and which the page then says as "Dismissed".
 * One key worded both, so a German reader pressed "Ausblenden", was asked
 * "Diese Änderung verwerfen?" and read "Verworfen" afterwards; the toast,
 * the dialog and the docs' steps each took the one word or the other, and
 * Arabic refused (رفض) a fix that it then listed as ignored (تم التجاهل).
 *
 * The answer is a key of its own, "Dismiss (turn down)", and each language
 * says one verb for it, its "Dismissed" status's: on the button, in every
 * sentence about dismissing, and where the docs name the button. The bare
 * "Dismiss" stays the word for what is put away. OneMeaningPerKey holds
 * which file looks up which of the two.
 */

const ANSWER: string = "Dismiss (turn down)";
const PUT_AWAY: string = "Dismiss";
const STATUS: string = "Dismissed";

// The word as the English says it, in any form of it.
const ENGLISH_WORD: RegExp = /dismiss/i;

/*
 * Each language's verb, as its button, its status and its sentences inflect
 * it, in small letters. Persian's is a short word, رد, which other words
 * hold too (مورد, "case"): on its own, or with the ending of a participle.
 */
const PERSIAN_LETTER: string = "[\\u0621-\\u064A\\u066E-\\u06D3]";
const VERB: Readonly<Record<string, RegExp>> = {
  ar: /تجاهل/,
  da: /afvis/,
  de: /verw[eo]rf|verwirf/,
  es: /desc[aá]rt/,
  fa: new RegExp(
    `(?<!${PERSIAN_LETTER})رد(?=شد|کنند|ش(?!${PERSIAN_LETTER})|(?!${PERSIAN_LETTER}))`,
  ),
  fr: /ignor/,
  hi: /खारिज|ख़ारिज/,
  it: /ignor/,
  ja: /却下/,
  ko: /무시/,
  nl: /negeer|negeren|genegeer/,
  no: /avvis/,
  pt: /dispens/,
  ru: /отклон/,
  sv: /avfärd/,
  "zh-CN": /忽略/,
  "zh-TW": /忽略/,
};

// Where one verb does both: a notice and a proposal are both "descartado".
const ONE_WORD_FOR_BOTH: ReadonlyArray<string> = ["es", "pt"];

/*
 * The texts that say "dismiss" of something else: a notice put away, whose
 * word is the language's Hide, and a report's own status at Huntress.
 */
const OF_SOMETHING_ELSE: ReadonlyArray<string> = [
  PUT_AWAY,
  "Dismiss rate hint",
  "Private Addresses Notice Dismissed At",
  "The notice was not dismissed. {{error}}",
  "The report's status in Huntress, such as sent, closed or dismissed.",
  "What happened: created for a new report, comment-added when someone commented on it, closed when it was closed or dismissed.",
];

// Arabic's marks over and under a letter, which a word is written with or without.
const ARABIC_MARKS: RegExp = /[\u064B-\u0652\u0670]/g;

function saysTheVerb(language: string, text: string): boolean {
  return VERB[language]!.test(text.toLowerCase().replace(ARABIC_MARKS, ""));
}

function readLocale(language: string): Record<string, string> {
  return JSON.parse(
    fs.readFileSync(path.join(LOCALES_DIRECTORY, `${language}.json`), "utf8"),
  ) as Record<string, string>;
}

const ENGLISH: Record<string, string> = readLocale("en");

// Every text of the Dashboard about dismissing what was proposed or found.
const TEXTS: Array<string> = Object.keys(ENGLISH).filter(
  (key: string): boolean => {
    return (
      typeof ENGLISH[key] === "string" &&
      ENGLISH_WORD.test(ENGLISH[key]!) &&
      !OF_SOMETHING_ELSE.includes(key)
    );
  },
);

describe("the verb of Dismissed, in every language", () => {
  test("each language the Dashboard is translated into has its verb here", () => {
    expect(Object.keys(VERB).sort()).toEqual([...TRANSLATED_LOCALES].sort());
  });

  test("the texts it is about are found, and the ones about something else are texts", () => {
    expect(TEXTS.length).toBeGreaterThan(60);
    expect(TEXTS).toEqual(
      expect.arrayContaining([
        ANSWER,
        STATUS,
        "Dismiss This Change?",
        "Approval dismissed",
        "Dismissed by {{name}}.",
      ]),
    );

    for (const key of OF_SOMETHING_ELSE) {
      expect({ key, isText: typeof ENGLISH[key] }).toEqual({
        key,
        isText: "string",
      });
    }
  });

  test.each(TRANSLATED_LOCALES)(
    "%s: the button is worded with the verb of the status it leaves",
    (language: string) => {
      const locale: Record<string, string> = readLocale(language);

      expect({
        status: locale[STATUS],
        saysTheVerb: saysTheVerb(language, locale[STATUS]!),
      }).toEqual({ status: locale[STATUS], saysTheVerb: true });
      expect({
        answer: locale[ANSWER],
        saysTheVerb: saysTheVerb(language, locale[ANSWER]!),
      }).toEqual({ answer: locale[ANSWER], saysTheVerb: true });
      expect(locale[ANSWER]).not.toMatch(ENGLISH_WORD);
    },
  );

  test.each(TRANSLATED_LOCALES)(
    "%s: the button never says Hide, nor what puts a notice away where that is another word",
    (language: string) => {
      const locale: Record<string, string> = readLocale(language);

      expect(locale[ANSWER]).not.toBe(locale["Hide"]);
      expect({
        language,
        isOneWord: locale[ANSWER] === locale[PUT_AWAY],
      }).toEqual({
        language,
        isOneWord: ONE_WORD_FOR_BOTH.includes(language),
      });
    },
  );

  /*
   * A text no translator has worded yet is still the English, which says
   * the English verb: npm run i18n:check counts those.
   */
  test.each(TRANSLATED_LOCALES)(
    "%s: every text about dismissing says that verb",
    (language: string) => {
      const locale: Record<string, string> = readLocale(language);
      const others: Array<string> = TEXTS.filter((key: string): boolean => {
        return (
          locale[key] !== ENGLISH[key] && !saysTheVerb(language, locale[key]!)
        );
      }).map((key: string): string => {
        return `${key} -> ${locale[key]}`;
      });

      expect(others).toEqual([]);
    },
  );

  test("what the button said before is caught (negative control)", () => {
    for (const [language, hide] of [
      ["de", "Ausblenden"],
      ["fr", "Masquer"],
      ["ja", "非表示"],
      ["fa", "پنهان کردن"],
      // "in the case of", which holds the letters of the verb.
      ["fa", "در مورد"],
      ["ar", "رفض الإصلاح"],
      ["zh-CN", "隐藏"],
    ] as Array<[string, string]>) {
      expect({ hide, saysTheVerb: saysTheVerb(language, hide) }).toEqual({
        hide,
        saysTheVerb: false,
      });
    }
  });
});

/*
 * THE DOCS NAME THE BUTTON AS THE SCREEN DRAWS IT.
 *
 * Every page that names Dismiss in bold, and how often as what: the
 * answer, what puts a card away, or the button of a message in Slack or
 * Microsoft Teams, which is English for every reader of the channel.
 */
interface NamedOnPage {
  answer?: number;
  putAway?: number;
  inChat?: number;
}

const DOCS_PAGES: Readonly<Record<string, NamedOnPage>> = {
  "ai/ai-sre": { answer: 1, inChat: 1 },
  "ai/mcp-server": { answer: 2 },
  "data-observability/connect": { answer: 1 },
  "data-observability/index": { answer: 2 },
  "data-security/integrations": { answer: 1 },
  "telemetry/cloud-costs": { answer: 1 },
  "telemetry/security-getting-started": { putAway: 1 },
  "workspace-connections/microsoft-teams": { inChat: 1 },
  "workspace-connections/slack": { inChat: 1 },
  "workspace-connections/video-calls": { answer: 1 },
};

const IN_ENGLISH: string = "**Dismiss**";

function docsPages(directory: string = ""): Array<string> {
  return fs
    .readdirSync(path.join(CONTENT_DIR, "en", directory), {
      withFileTypes: true,
    })
    .flatMap((entry: fs.Dirent): Array<string> => {
      const name: string = path.posix.join(directory, entry.name);

      if (entry.isDirectory()) {
        return docsPages(name);
      }

      return name.endsWith(".md") ? [name.slice(0, -".md".length)] : [];
    });
}

function linesOf(language: string, page: string): Array<string> {
  return fs
    .readFileSync(path.join(CONTENT_DIR, language, `${page}.md`), "utf8")
    .split("\n");
}

function countOf(text: string, piece: string): number {
  return text.split(piece).length - 1;
}

describe("the docs name the button as the Dashboard draws it", () => {
  test("every page that names it is listed here, as often as it does", () => {
    const named: Record<string, number> = {};

    for (const page of docsPages()) {
      const times: number = countOf(linesOf("en", page).join("\n"), IN_ENGLISH);

      if (times > 0) {
        named[page] = times;
      }
    }

    expect(named).toEqual(
      Object.fromEntries(
        Object.entries(DOCS_PAGES).map(
          ([page, times]: [string, NamedOnPage]): [string, number] => {
            return [
              page,
              (times.answer || 0) + (times.putAway || 0) + (times.inChat || 0),
            ];
          },
        ),
      ),
    );
  });

  test("the pages that name the answer read it by its own key", () => {
    const byOwnKey: Array<string> = Object.keys(LABELS_DRAWN_BY_OWN_KEY)
      .filter((page: string): boolean => {
        return LABELS_DRAWN_BY_OWN_KEY[page]![PUT_AWAY] !== undefined;
      })
      .sort();

    expect(byOwnKey).toEqual(
      Object.keys(DOCS_PAGES)
        .filter((page: string): boolean => {
          return DOCS_PAGES[page]!.answer !== undefined;
        })
        .sort(),
    );

    for (const page of byOwnKey) {
      expect(LABELS_DRAWN_BY_OWN_KEY[page]![PUT_AWAY]).toBe(ANSWER);
    }
  });

  test.each(TRANSLATED_LANGUAGES)(
    "%s: each line that names it says the word of the button it means",
    (language: string) => {
      for (const [page, times] of Object.entries(DOCS_PAGES)) {
        const translated: Array<string> = linesOf(language, page);

        // The lines of the translation whose English names the button.
        const lines: string = linesOf("en", page)
          .map((line: string, index: number): string => {
            return line.includes(IN_ENGLISH) ? translated[index] || "" : "";
          })
          .join("\n");
        const answer: string = drawnLabelOnPage(language, page, PUT_AWAY);
        const putAway: string = drawnDashboardLabel(language, PUT_AWAY);

        expect({
          page,
          answer: times.answer ? countOf(lines, `**${answer}**`) : undefined,
          putAway: times.putAway ? countOf(lines, `**${putAway}**`) : undefined,
          inChat: countOf(lines, IN_ENGLISH) || undefined,
        }).toEqual({
          page,
          answer: times.answer,
          putAway: times.putAway,
          inChat: times.inChat,
        });

        // And no line about the answer names what puts a notice away.
        if (times.answer && !ONE_WORD_FOR_BOTH.includes(language)) {
          expect({ page, hide: countOf(lines, `**${putAway}**`) }).toEqual({
            page,
            hide: 0,
          });
        }
      }
    },
  );
});
