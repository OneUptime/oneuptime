"use strict";

/*
 * Unit tests for Scripts/I18n/DocsFacts.js: which translated docs lines give
 * the facts of their English line, and which give others.
 *
 * Run: node --test Scripts/I18n/Tests/
 */

const { describe, test } = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");

const { docsFactProblems } = require("../DocsFacts");
const { DOCS_TRANSLATED_LOCALES } = require("../ValidateLocales");

const CONTENT = path.resolve(
  __dirname,
  "../../../packages/App/FeatureSet/Docs/Content",
);

// Three to twelve in each language, as its docs write them.
const THREE_TO_TWELVE = {
  da: "tre fire fem seks syv otte ni ti elleve tolv",
  de: "drei vier fünf sechs sieben acht neun zehn elf zwölf",
  es: "tres cuatro cinco seis siete ocho nueve diez once doce",
  fa: "سه چهار پنج شش هفت هشت نه ده یازده دوازده",
  fr: "trois quatre cinq six sept huit neuf dix onze douze",
  hi: "तीन चार पाँच छह सात आठ नौ दस ग्यारह बारह",
  it: "tre quattro cinque sei sette otto nove dieci undici dodici",
  ja: "三 四 五 六 七 八 九 十 十一 十二",
  ko: "세 네 다섯 여섯 일곱 여덟 아홉 열 열한 열두",
  nl: "drie vier vijf zes zeven acht negen tien elf twaalf",
  no: "tre fire fem seks sju åtte ni ti elleve tolv",
  pt: "três quatro cinco seis sete oito nove dez onze doze",
  ru: "три четыре пять шесть семь восемь девять десять одиннадцать двенадцать",
  sv: "tre fyra fem sex sju åtta nio tio elva tolv",
  "zh-CN": "三 四 五 六 七 八 九 十 十一 十二",
  "zh-TW": "三 四 五 六 七 八 九 十 十一 十二",
};
const ENGLISH_THREE_TO_TWELVE =
  "three four five six seven eight nine ten eleven twelve".split(" ");

// The same facts, written as each language writes them.
const SAME = [
  // Digits of another script, and what stands between them.
  ["fa", "Keep it 30 days.", "۳۰ روز نگه دارید."],
  ["hi", "Up to 100,000 rows.", "अधिकतम 1,00,000 पंक्तियाँ।"],
  ["ja", "Port 443 is open.", "ポート４４３が開いています。"],
  ["de", "At most 10,000 rows.", "Höchstens 10.000 Zeilen."],
  ["fr", "At most 10,000 rows.", "Au plus 10\u202F000 lignes."],
  ["no", "At most 1,000,000 rows.", "Høyst 1 000 000 rader."],
  ["da", "Within 1.5 seconds.", "Inden for 1,5 sekund."],
  ["de", "Article 33(3) of the GDPR.", "Artikel 33.3 der DSGVO."],
  // Larger numbers in words, and the East Asian ten thousands.
  ["ja", "Up to 10,000 rows.", "最大 1万行です。"],
  ["zh-CN", "Up to 250,000 rows.", "最多 25 万行。"],
  ["zh-TW", "Up to 1.2 million rows.", "最多 120 萬列。"],
  ["ko", "Up to 100,000 rows.", "최대 10만 개의 행."],
  ["hi", "Up to 100,000 rows.", "अधिकतम 1 लाख पंक्तियाँ।"],
  ["de", "A model with 1M tokens.", "Ein Modell mit 1.000.000 Token."],
  ["ko", "Two thousand people.", "2000명입니다."],
  ["ja", "The twenty-fifth host.", "25 台目のホストです。"],
  ["es", "Half an hour later.", "30 minutos después."],
  ["it", "On call around the clock.", "Reperibile 24 ore su 24."],
  // Times of the day.
  ["de", "From 6 PM to 9:30 p.m.", "Von 18 bis 21:30 Uhr."],
  ["nl", "From 6 PM to 7 AM.", "Van 18.00 tot 7.00 uur."],
  ["fr", "It starts at 12 PM.", "Il commence à 12 h."],
  // A number in words on one line and in digits on the other.
  ["de", "It has 5 pages.", "Es hat fünf Seiten."],
  ["de", "It has five pages.", "Es hat 5 Seiten."],
  ["ru", "It has 0 pages.", "В нём ноль страниц."],
  ["ko", "Two or three people.", "두세 명."],
  ["nl", "Pick **Every Five Minutes**.", "Kies **Every Five Minutes**."],
  // What is not a number to compare.
  ["de", "In the past 1 minute.", "In der letzten Minute."],
  ["ja", "Wait a minute.", "1 分待ちます。"],
  ["es", "One of the two sides.", "Uno de los lados."],
  ["fr", "All three show it.", "Toutes l'affichent."],
  ["it", "Those four settings.", "Queste impostazioni."],
  ["pt", "See https://example.com/v42.", "Veja https://example.com/v41."],
  ["pt", "See [it](/docs/a#step-42).", "Veja [isto](/docs/a#passo-41)."],
  // Code as code, or as words of its own.
  ["de", "Set `PORT` to `8080`.", "Setzen Sie `PORT` auf `8080`."],
  ["de", "Set `PORT`.", "Setzen Sie PORT."],
  ["da", "The `browser-runner` starts.", "En browser runner starter."],
  // Products, in the plural and as Danish writes them.
  ["it", "Read NetworkPolicies.", "Legge ogni NetworkPolicy."],
  ["da", "Several vCenters.", "Flere vCentre."],
  ["ja", "OneUptime asks 4 GiB.", "4 ギガバイトが必要です。"],
  // Names in bold: each step of a path, repeated names, one word for two names.
  ["fa", "Open **Home → Logs**.", "**خانه** ← **گزارش‌ها** را باز کنید."],
  ["ko", "**Save** it, or close it.", "**저장**하세요. **저장** 또는 닫기."],
  ["da", "**Incident** or **Event**.", "**Hændelse** eller **Hændelse**."],
  // Lines that are not translated yet, and empty ones.
  ["sv", "It keeps 30 days.", "It keeps 30 days."],
  ["sv", "It keeps 30 days.", ""],
];

// Another fact, and what the check says about it.
const OTHER = [
  // A number changed, on either side.
  ["de", "Keep it 45 days.", "30 Tage aufbewahren.", "leaves out 45, says 30"],
  ["fa", "Keep it 45 days.", "۳۰ روز نگه دارید.", "leaves out 45, says 30"],
  ["ja", "Up to 10,000 rows.", "最大 10万行です。", "leaves out 10,000"],
  ["fr", "At most 1.5 GB.", "Au plus 15 GB.", "leaves out 1.5, says 15"],
  ["fr", "At most 1.5 GB.", "Au plus 2,5 GB.", "leaves out 1.5"],
  ["de", "From 6 PM.", "Ab 19 Uhr.", "leaves out 6, says 19"],
  ["de", "It has 5 pages.", "Es hat sechs Seiten.", "leaves out 5"],
  ["de", "It has five pages.", "Es hat sechs Seiten.", "leaves out five"],
  ["de", "It has pages.", "Es hat 14 Seiten.", "says 14"],
  ["de", "It has 14 pages.", "Es hat Seiten.", "leaves out 14"],
  ["nl", "Twenty-five of 3 kinds.", "25 soorten.", "leaves out 3"],
  // Code changed, dropped or added.
  ["de", "Set `HOST`.", "Setzen Sie `PORT`.", "leaves out `HOST`, says `PORT`"],
  ["de", "Set `HOST`.", "Setzen Sie es.", "leaves out `HOST`"],
  ["de", "Set it.", "Setzen Sie `PORT`.", "says `PORT`"],
  ["de", "Set `PORT`.", "Setzen Sie PORTS.", "leaves out `PORT`"],
  [
    "es",
    "It is `true`.",
    "Es `verdadero`.",
    "leaves out `true`, says `verdadero`",
  ],
  // A product the English line got later.
  ["it", "On AWS and OpenStack.", "Su AWS.", "leaves out OpenStack"],
  ["ru", "Reads BigQuery.", "Читает.", "leaves out BigQuery"],
  // A name in bold that came or went.
  [
    "pt",
    "Turn on **Logs** and **Traces**.",
    "Ative **Logs**.",
    "has 1 name(s) in bold, English 2",
  ],
  [
    "pt",
    "Open **Settings → Logs**.",
    "Abra **Configurações**.",
    "has 1 name(s) in bold, English 2",
  ],
  ["pt", "Open it.", "Abra **isto**.", "has 1 name(s) in bold, English 0"],
  // Several at once, each named once.
  [
    "sv",
    "Set `A` to 40, or `A` to 40 again.",
    "Ange `B` till **50**.",
    "leaves out 40, `A`, says 50, `B`, has 1 name(s) in bold, English 0",
  ],
];

describe("docsFactProblems", () => {
  for (const [language, english, translated] of SAME) {
    test(`${language}: "${translated}" says what "${english}" says`, () => {
      assert.deepEqual(docsFactProblems(language, english, translated), []);
    });
  }

  for (const [language, english, translated, problem] of OTHER) {
    test(`${language}: "${translated}" for "${english}": ${problem}`, () => {
      assert.deepEqual(docsFactProblems(language, english, translated), [
        `line 1 ${problem}`,
      ]);
    });
  }

  for (const language of DOCS_TRANSLATED_LOCALES) {
    test(`${language}: three to twelve, in words and in digits`, () => {
      const words = THREE_TO_TWELVE[language].split(" ");
      assert.equal(words.length, ENGLISH_THREE_TO_TWELVE.length);

      words.forEach((word, index) => {
        const digits = String(index + 3);
        const english = ENGLISH_THREE_TO_TWELVE[index];
        for (const [said, written] of [
          [english, word],
          [english, digits],
          [digits, word],
          [digits, digits],
        ]) {
          assert.deepEqual(
            docsFactProblems(language, `- ${said} -`, `– ${written} –`),
            [],
            `${said} as ${written}`,
          );
        }
        assert.deepEqual(
          docsFactProblems(language, `- ${english} -`, "–"),
          [`line 1 leaves out ${english}`],
          `${english} left out`,
        );
      });
    });
  }

  test("a page's lines are compared each with the English line in its place", () => {
    assert.deepEqual(
      docsFactProblems(
        "de",
        "# Title\n\nKeep 30 days.\n\nPort 8080.",
        "# Titel\n\n30 Tage.\n\nPort 9090.",
      ),
      ["line 5 leaves out 8080, says 9090"],
    );
  });

  test("a page that lost a line is told so, not each line after it", () => {
    assert.deepEqual(
      docsFactProblems(
        "de",
        "# Title\n\nKeep 30 days.\n\nPort 8080.",
        "# Titel\n\nPort 8080.",
      ),
      [
        "the page has 3 lines, English 5: each translated line stands where its English line does",
      ],
    );
  });

  test("a paragraph the English page wraps is compared as one", () => {
    const english = "# Title\n\nKeep it\n30 days on\nport 8080.\n";
    assert.deepEqual(
      docsFactProblems("de", english, "# Titel\n\n30 Tage auf Port 8080.\n"),
      [],
    );
    assert.deepEqual(
      docsFactProblems("de", english, "# Titel\n\n30 Tage auf Port 80.\n"),
      ["line 3 leaves out 8080, says 80"],
    );
  });

  test("a number changed on any English page is missed in its translation", () => {
    const pages = fs
      .readdirSync(path.join(CONTENT, "en"), { recursive: true })
      .filter((file) => {
        return file.endsWith(".md");
      })
      .sort();
    let changed = 0;

    pages.forEach((page, index) => {
      const language =
        DOCS_TRANSLATED_LOCALES[index % DOCS_TRANSLATED_LOCALES.length];
      const lines = fs
        .readFileSync(path.join(CONTENT, "en", page), "utf8")
        .split("\n");
      const translated = fs.readFileSync(
        path.join(CONTENT, language, page),
        "utf8",
      );
      const at = lines.findIndex((line, number) => {
        return (
          / \d\d [a-z]/.test(line) &&
          !line.includes("`") &&
          line !== translated.split("\n")[number]
        );
      });
      if (at === -1 || lines.length !== translated.split("\n").length) {
        return;
      }

      lines[at] = lines[at].replace(/ \d\d (?=[a-z])/, " 98765 ");
      changed++;
      const problems = docsFactProblems(language, lines.join("\n"), translated);
      assert.equal(problems.length, 1, `${language}/${page}: ${problems}`);
      assert.match(problems[0], new RegExp(`^line ${at + 1} leaves out 98765`));
    });

    assert.ok(changed > 100, `${changed} pages changed`);
  });
});
