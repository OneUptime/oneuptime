"use strict";

/*
 * Holds each line of a translated docs page to the facts of its English line.
 *
 * Somebody who sets up what a page says reads it in one language. When an
 * English line changes and a translation of it is forgotten, that reader
 * keeps the old number or the old setting, and nothing on the page says so.
 * A translated line therefore gives:
 *
 *   - the same code: a command, a setting, a value, in backticks;
 *   - the same numbers, in digits, or in words from three to twelve;
 *   - the same products, by the names no language translates, as OpenStack;
 *   - as many names in bold, which is what a reader clicks or picks.
 *
 * A fact written another way is the same fact: digits of another script,
 * 1,000 as 1.000, 10,000 as 1万, 6 PM as 18:00, three as 3, and a name that is
 * code on one line and plain words on the other. The number 1 is left out:
 * "the past 1 minute" is "der letzten Minute", and "a minute" is "1 分". So is
 * "two" in words, which other languages say as "both", "the other" or "a pair".
 */

const {
  pairedLines,
} = require("../../packages/App/Tests/FeatureSet/Docs/DocsLinePairing.ts");

const CODE = /(`+)(.+?)\1/g;
const BOLD = /\*\*(.+?)\*\*/g;
// A path in bold names each of its steps, and a page that is read from the right writes each step in bold by itself.
const PATH_ARROW = /\s*[→←>]\s*/;
const NOT_PROSE = /\]\([^)]*\)|https?:\/\/[^\s)]+|<[^<>]*>/g;

// A name with a capital inside is a product's, or something in one: BigQuery, DaemonSet. A shorter one is a unit, as MiB, and OneUptime is often "it".
const PRODUCT = /\b(?!OneUptime)(?=\w*[a-z][A-Z])\w{5,}/g;
// How a name may end otherwise in another language: "NetworkPolicies", and the Danish "vCentre" for "vCenters".
const ENDING = /(?:ies|es|ers?|y|s)$/;

// The zero of each other script the docs are written in: Arabic, Persian, Devanagari, fullwidth.
const OTHER_ZEROS = [0x0660, 0x06f0, 0x0966, 0xff10];
const OTHER_DIGITS = /[\u0660-\u0669\u06F0-\u06F9\u0966-\u096F\uFF10-\uFF19]/g;

// Digits with what stands between them in a thousand, a decimal, a time or a version.
const NUMBER =
  /\d{1,3}(?: \d{3})+(?!\d)|\d+(?:[.,:'\u2019\u00A0\u2009\u202F\u066B\u066C]\d+)*/g;
const NOT_DIGITS = /\D+/g;
const DECIMAL = /^\d+[.,]\d{1,2}$/;
const AFTERNOON = /^\s*p\.?m\b/i;

// The words behind a number that make it larger, with the zeros they stand for. The English "1M tokens" has one too.
const ZEROS = {
  thousand: 3,
  million: 6,
  billion: 9,
  M: 6,
  万: 4,
  萬: 4,
  만: 4,
  亿: 8,
  億: 8,
  억: 8,
  लाख: 5,
  करोड़: 7,
};
const ZEROS_AFTER = new RegExp(
  `^[ \\u00A0]?(${Object.keys(ZEROS).join("|")})(?![A-Za-z])`,
);

const LARGEST_IN_WORDS = 12;

/*
 * How each language writes 0 to 12: how the words begin, since "drei" is in
 * dreimal, dreistellig and dritte too. A word that ends in "." stands by
 * itself. A number above twelve is in digits in every language.
 */
const NUMBER_WORDS = {
  en: "zero|one|two|three|four|five|six|seven|eight|nine|ten.|eleven|twelve",
  da: "nul|en|to. begge|tre|fire fjerde|fem|seks sjette|syv|otte|ni|ti|elleve|tolv",
  de: "null|ein|zwei beide|drei drit|vier|fünf|sechs|sieben|acht|neun|zehn|elf|zwölf",
  es: "cero|un|dos ambos ambas|tres triple|cuatro|cinco|seis|siete|ocho|nueve|diez|once|doce",
  fa: "صفر|یک|دو|سه|چهار|پنج|شش|هفت|هشت|نه نُه|ده|یازده|دوازده",
  fr: "zéro|un|deux|trois triple|quatre|cinq|six|sept|huit|neuf|dix dizaine|onze|douz",
  hi: "शून्य|एक|दो|तीन|चार|पाँच पांच|छह छः|सात|आठ|नौ|दस|ग्यारह|बारह",
  it: "zero|un|due entramb|tre tri|quattro|cinque|sei|sette|otto|nove|dieci decina|undici|dodici",
  ja: "ゼロ|一|二|三|四|五|六|七|八|九|十|十一|十二",
  ko: "영. 제로|한 하나|두 둘|세 셋 사흘 삼. 두세|네 넷 사.|다섯 오.|여섯 육.|일곱 칠. 이레|여덟 팔.|아홉 구.|열 십.|열한|열두",
  nl: "nul|een één|twee beide|drie der|vier|vijf|zes|zeven|acht|negen|tien|elf|twaalf",
  no: "null|en|to. begge|tre|fire fjerde|fem|seks sjette|sju syv|åtte|ni|ti|elleve|tolv",
  pt: "zero|um|dois duas ambos ambas|três triplo|quatro|cinco|seis|sete|oito|nove|dez|onze|doze",
  ru: "ноль нуля нулю|од|дв оба обе обои|тр втрое|четыр четвер вчетверо|пят|шест|сем|восем восьм|девят|десят|одиннадцат|двенадцат",
  sv: "noll|en ett|två båda varannan vartannat|tre|fyra fjärde|fem|sex sjätte|sju|åtta åttonde|nio|tio|elva|tolv tolfte",
  "zh-CN": "零|一|两 二 双|三|四|五|六|七|八|九|十|十一|十二",
  "zh-TW": "零|一|兩 二 雙|三|四|五|六|七|八|九|十|十一|十二",
};
// Chinese and Japanese put no space between words, so a word begins anywhere.
const NO_SPACES = new Set(["ja", "zh-CN", "zh-TW"]);

// For each language, what finds each number from 0 to 12 in words.
const WORDS_OF = new Map(
  Object.entries(NUMBER_WORDS).map(([language, words]) => {
    const start = NO_SPACES.has(language) ? "" : "(?<![\\p{L}\\p{M}])";
    return [
      language,
      words.split("|").map((group) => {
        const any = group
          .replace(/\./g, "(?![\\p{L}\\p{M}])")
          .replace(/ /g, "|");
        return new RegExp(`${start}(?:${any})`, "iu");
      }),
    ];
  }),
);

// "Three" and "twelve", but not the five of "twenty-five", nor "all three" or "the two", which count what the line lists: other languages say "all of them", "both", "these".
const ENGLISH_NUMBER_WORD =
  /(?<!\b(?:all|any|the|these|those|\w+ty)[ -])\b(?:three|four|five|six|seven|eight|nine|ten|eleven|twelve)\b(?![ -](?:hundred|thousand|million))/gi;
// A line that says a larger number in words, which a translation may write in digits.
const LARGER_IN_WORDS =
  /\b(?:half|quarter|hex|thirteen|fourteen|(?:twen|thir|for|fif|six|seven|eigh|nine)(?:teen|ty|tieth)|hundred|thousand|million)/i;

function withAsciiDigits(text) {
  return text.replace(OTHER_DIGITS, (digit) => {
    const code = digit.charCodeAt(0);
    const zero = OTHER_ZEROS.find((first) => {
      return code >= first && code < first + 10;
    });
    return String(code - zero);
  });
}

function proseOf(line) {
  return withAsciiDigits(line).replace(CODE, " ").replace(NOT_PROSE, "] ");
}

// The code of a line, one space where it wraps.
function codeOf(line) {
  return [...line.matchAll(CODE)].map((match) => {
    return match[2].trim().replace(/\s+/g, " ");
  });
}

function namesInBold(line) {
  return [...line.matchAll(BOLD)].flatMap((match) => {
    return match[1].split(PATH_ARROW);
  });
}

// Each number of a line in digits: as it is written, and every way another line may write it, first without what stands between a thousand's digits.
function numbersOf(prose) {
  return [...prose.matchAll(NUMBER)].map((match) => {
    const written = match[0];
    const after = prose.slice(match.index + written.length).slice(0, 10);
    const ways = [
      DECIMAL.test(written)
        ? written.replace(",", ".")
        : written.replace(NOT_DIGITS, ""),
    ];

    // 6 PM is 18:00 as well.
    const parts = written.split(NOT_DIGITS);
    if (AFTERNOON.test(after) && Number(parts[0]) < 12) {
      ways.push(String(Number(parts[0]) + 12));
      parts.push("00");
    }

    const zeros = after.match(ZEROS_AFTER);
    if (zeros) {
      ways.push(String(Math.round(ways[0] * 10 ** ZEROS[zeros[1]])));
    }

    return { written, ways, parts };
  });
}

function factsOf(line) {
  const prose = proseOf(line);
  const numbers = numbersOf(prose);
  return {
    line,
    prose,
    code: codeOf(line),
    names: namesInBold(line),
    numbers,
    // Whole and in their parts: "5:14" is "5.14", and "Article 33(3)" is "artikel 33.3".
    values: new Set(
      numbers.flatMap((number) => {
        return [...number.ways, ...number.parts];
      }),
    ),
  };
}

// What an English line asks of its translations, kept because there are sixteen of them.
const englishFacts = new Map();
function englishFactsOf(line) {
  let facts = englishFacts.get(line);
  if (facts === undefined) {
    facts = factsOf(line);
    facts.products = facts.prose.match(PRODUCT) || [];
    facts.asked = [
      ...facts.numbers.filter((number) => {
        return number.written !== "1";
      }),
      ...[...facts.prose.matchAll(ENGLISH_NUMBER_WORD)].map(([written]) => {
        const value = WORDS_OF.get("en").findIndex((word) => {
          return word.test(written);
        });
        return { written, ways: [String(value)], parts: [] };
      }),
    ];
    // A day is 24 hours, and so is "round the clock".
    if (/\b(?:day|clock)\b/i.test(facts.prose)) {
      facts.values.add("24");
    }
    englishFacts.set(line, facts);
  }
  return facts;
}

// Whether a line gives this number: in digits, or in words of one of these languages.
function givesNumber(facts, number, languages) {
  return (
    number.ways.some((way) => {
      return (
        facts.values.has(way) ||
        languages.some((language) => {
          return WORDS_OF.get(language)[way]?.test(facts.prose);
        })
      );
    }) ||
    (number.parts.length > 1 &&
      number.parts.every((part) => {
        return facts.values.has(part);
      }))
  );
}

// Whether a line gives this code: as code, or as words of its own ("the `browser-runner`" is "the browser runner").
function givesCode(facts, code) {
  if (facts.code.includes(code)) {
    return true;
  }
  const plain = (text) => {
    return text.toLowerCase().replace(/[-`]/g, " ");
  };
  const at = plain(facts.line).indexOf(plain(code));
  return (
    at !== -1 &&
    !/[\p{L}\p{N}_]/u.test(
      `${facts.line[at - 1] || ""}${facts.line[at + code.length] || ""}`,
    )
  );
}

function givesProduct(facts, name) {
  return facts.line
    .toLowerCase()
    .includes(name.replace(ENDING, "").toLowerCase());
}

// A translation may repeat a name in bold where English says "it", and two names may be one word in its language.
function sameNames(one, other) {
  return (
    one.length === other.length || new Set(one).size === new Set(other).size
  );
}

// What a translated line gives otherwise than its English line, in words.
function differences(language, english, translated) {
  const written = (numbers, codes, products = []) => {
    const all = [
      ...numbers.map((number) => {
        return number.written;
      }),
      ...products,
      ...codes.map((code) => {
        return `\`${code}\``;
      }),
    ];
    return [...new Set(all)].join(", ");
  };

  const leavesOut = written(
    english.asked.filter((number) => {
      return !givesNumber(translated, number, [language, "en"]);
    }),
    english.code.filter((code) => {
      return !givesCode(translated, code);
    }),
    english.products.filter((name) => {
      return !givesProduct(translated, name);
    }),
  );
  const says = written(
    translated.numbers.filter((number) => {
      return (
        Number(number.ways[0]) > LARGEST_IN_WORDS &&
        !givesNumber(english, number, []) &&
        !LARGER_IN_WORDS.test(english.prose)
      );
    }),
    translated.code.filter((code) => {
      return !givesCode(english, code);
    }),
  );

  return [
    leavesOut && `leaves out ${leavesOut}`,
    says && `says ${says}`,
    !sameNames(english.names, translated.names) &&
      `has ${translated.names.length} name(s) in bold, English ${english.names.length}`,
  ].filter(Boolean);
}

// The lines of a translated page that give other facts than their English lines, each with what to compare.
function docsFactProblems(language, english, translated) {
  const englishLines = english.split("\n");
  const translatedLines = translated.split("\n");
  const pairs = pairedLines(englishLines, translatedLines);

  if (
    englishLines.length !== translatedLines.length &&
    pairs.length === translatedLines.length
  ) {
    return [
      `the page has ${translatedLines.length} lines, English ${englishLines.length}: each translated line stands where its English line does`,
    ];
  }

  return pairs.flatMap((pair) => {
    if (pair.text === pair.english || pair.text.trim() === "") {
      return [];
    }
    const found = differences(
      language,
      englishFactsOf(pair.english),
      factsOf(pair.text),
    );
    return found.length > 0
      ? [`line ${pair.line + 1} ${found.join(", ")}`]
      : [];
  });
}

module.exports = { docsFactProblems };
