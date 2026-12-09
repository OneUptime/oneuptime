import { SUPPORTED_DOCS_LANGUAGE_CODES } from "../../../FeatureSet/Docs/Utils/I18n";
import {
  GROUPING_MODE_OPTIONS,
  GROUPING_RULE_COPY,
  GROUPING_RULE_TEMPLATES,
  GroupingModeOption,
  GroupingRuleKind,
  GroupingRuleTemplate,
} from "../../../FeatureSet/Dashboard/src/Utils/GroupingRule/GroupingRuleSetup";
import { readPage } from "./DocsContentSupport";
import { readDashboardSource } from "./DocsDashboardMenus";
import { drawnDashboardLabel } from "./DocsDashboardLabels";
import { toLatinDigits } from "./DocsTranslationChecks";
import { describe, expect, it } from "@jest/globals";

/*
 * INCIDENT SETTINGS & AUTOMATION AGAINST THE FORMS IT DESCRIBES (#13447).
 *
 * The settings page describes the incident grouping rule form: its
 * ready-made rules, the answers to "Group incidents by" and the switches
 * Custom adds. #13428 added a template, an answer and a switch to that form,
 * and #13446 brought Alert Episodes up to date, which AlertDocsFacts reads.
 * Nothing read this page, so it went on offering five templates, six
 * answers and six switches in all seventeen languages.
 *
 * These read the form from its source - GroupingRuleSetup's templates and
 * answers, the Group By step of the incident grouping rule page - and hold
 * the English page and every translation to it: each names the Dashboard as
 * its own Dashboard draws it, on the English page's lines, and says how many
 * there are. A template, an answer or a switch the form gains fails here
 * until every language names it.
 */

const SETTINGS_PAGE: string = "incidents/settings";

const KIND: GroupingRuleKind = GroupingRuleKind.Incident;

const INCIDENT_GROUPING_RULES_PAGE: string =
  "Pages/Incidents/Settings/IncidentGroupingRules.tsx";

// A field of the grouping rule form's Group By step, by its title: the step's switches.
const GROUP_BY_SWITCH_TITLE: RegExp =
  /title: "([^"\n]+)",\n\s*stepId: "group-by",/g;

// Every **bold** span of a piece of markdown, in order.
const BOLD: RegExp = /\*\*([^*\n]+?)\*\*/g;

// A table cell's number, as it states it: 30, 1. A translation may write its digits.
const NUMBER: RegExp = /\d+/;

const ENGLISH_LINES: Array<string> = readPage("en", SETTINGS_PAGE).split("\n");

/*
 * How each language says the counts the page states, as the sentence that
 * states them writes them: the ready-made rules ("sees six ready-made
 * rules ... the same six") and the switches Custom adds ("the seven
 * switches"). A count the form changes is missing here, and fails, until
 * the pages and this list say the new one.
 */
const TEMPLATE_COUNT_WORDS: Record<string, Record<number, string>> = {
  en: { 6: "six" },
  da: { 6: "seks" },
  de: { 6: "sechs" },
  es: { 6: "seis" },
  fa: { 6: "شش" },
  fr: { 6: "six" },
  hi: { 6: "छह" },
  it: { 6: "sei" },
  ja: { 6: "6 つ" },
  ko: { 6: "여섯 개" },
  nl: { 6: "zes" },
  no: { 6: "seks" },
  pt: { 6: "seis" },
  ru: { 6: "шесть" },
  sv: { 6: "sex" },
  "zh-CN": { 6: "六条" },
  "zh-TW": { 6: "六條" },
};

const SWITCH_COUNT_WORDS: Record<string, Record<number, string>> = {
  en: { 7: "seven" },
  da: { 7: "syv" },
  de: { 7: "sieben" },
  es: { 7: "siete" },
  fa: { 7: "هفت" },
  fr: { 7: "sept" },
  hi: { 7: "सात" },
  it: { 7: "sette" },
  ja: { 7: "7 つ" },
  ko: { 7: "일곱" },
  nl: { 7: "zeven" },
  no: { 7: "sju" },
  pt: { 7: "sete" },
  // "with seven switches": the instrumental case.
  ru: { 7: "семью" },
  sv: { 7: "sju" },
  "zh-CN": { 7: "七个" },
  "zh-TW": { 7: "七個" },
};

// A Dashboard label in bold, as this language's Dashboard draws it.
function bold(language: string, english: string): string {
  return `**${drawnDashboardLabel(language, english)}**`;
}

function boldSpans(markdown: string): Array<string> {
  return Array.from(markdown.matchAll(BOLD)).map(
    (match: RegExpMatchArray): string => {
      return `**${match[1] as string}**`;
    },
  );
}

// Whether `expected` is a run of `spans`, in order and side by side.
function hasRun(spans: Array<string>, expected: Array<string>): boolean {
  for (
    let start: number = 0;
    start <= spans.length - expected.length;
    start++
  ) {
    if (
      expected.every((span: string, offset: number): boolean => {
        return spans[start + offset] === span;
      })
    ) {
      return true;
    }
  }

  return false;
}

// How many times `word` is in `text`, whatever its case.
function timesSaid(text: string, word: string): number {
  return text.toLowerCase().split(word.toLowerCase()).length - 1;
}

// The cells of a markdown table row, trimmed, without the empty outer ones.
function tableCells(row: string): Array<string> {
  return row
    .split("|")
    .slice(1, -1)
    .map((cell: string): string => {
      return cell.trim();
    });
}

/*
 * The index of the one English line that starts with `start`. Every
 * translation keeps it on the same line (IncidentDocsTranslations, and the
 * docs README's line-for-line rule), so the same index finds it in each.
 */
function englishLineStarting(start: string): number {
  const indexes: Array<number> = ENGLISH_LINES.map(
    (line: string, index: number): number => {
      return line.startsWith(start) ? index : -1;
    },
  ).filter((index: number): boolean => {
    return index >= 0;
  });

  expect({ start, lines: indexes.length }).toEqual({ start, lines: 1 });

  return indexes[0] as number;
}

// The body rows of the first table after line `after` of a page.
function tableRowsAfter(lines: Array<string>, after: number): Array<string> {
  let at: number = after + 1;

  while (at < lines.length && !(lines[at] as string).startsWith("|")) {
    at++;
  }

  const rows: Array<string> = [];

  while (at < lines.length && (lines[at] as string).startsWith("|")) {
    rows.push(lines[at] as string);
    at++;
  }

  // Not its header and the line under it.
  return rows.slice(2);
}

// The Group By step's switches, as the incident grouping rule form draws them, in order.
function groupBySwitches(): Array<string> {
  return Array.from(
    readDashboardSource(INCIDENT_GROUPING_RULES_PAGE).matchAll(
      GROUP_BY_SWITCH_TITLE,
    ),
  ).map((match: RegExpMatchArray): string => {
    return match[1] as string;
  });
}

// "**A**, **B** and **C**", in the English page's words.
function boldList(labels: Array<string>, lastJoin: string): string {
  return `${labels
    .slice(0, -1)
    .map((label: string): string => {
      return `**${label}**`;
    })
    .join(", ")}${lastJoin}**${labels[labels.length - 1] as string}**`;
}

// How many minutes or hours a template's window is, as its row states it.
function windowNumber(minutes: number): number {
  return minutes % 60 === 0 ? minutes / 60 : minutes;
}

const TEMPLATES: Array<GroupingRuleTemplate> = GROUPING_RULE_TEMPLATES;

const ANSWERS: Array<string> = GROUPING_MODE_OPTIONS.map(
  (option: GroupingModeOption): string => {
    return option.title;
  },
);

const SWITCHES: Array<string> = groupBySwitches();

// The lines that state them, on the English page and in every translation.
const TEMPLATES_LEAD_LINE: number = englishLineStarting(
  "**Start from a template.**",
);
const GROUPING_LINE: number = englishLineStarting(
  `- **${GROUPING_RULE_COPY.groupingStepTitle}** — **${GROUPING_RULE_COPY.modeFieldTitle[KIND]}**:`,
);

describe("the incident grouping rule form, as the source has it", () => {
  it("offers six ready-made rules, seven answers and a Group By step of seven switches", () => {
    // #13428 added a rule, an answer and a switch for the affected resource.
    expect(
      TEMPLATES.map((template: GroupingRuleTemplate): string => {
        return template.name[KIND];
      }),
    ).toContain("Group incidents on the same affected resource");
    expect(ANSWERS).toContain("Affected Resource");
    expect(SWITCHES).toContain("Group By Affected Resource");

    expect(TEMPLATES).toHaveLength(6);
    expect(ANSWERS).toHaveLength(7);
    expect(SWITCHES).toHaveLength(7);

    // The step those switches are on, which Custom adds.
    expect(readDashboardSource(INCIDENT_GROUPING_RULES_PAGE)).toContain(
      'title: "Group By",\n            id: "group-by"',
    );
  });

  it("has a word for each count the page states, in every language", () => {
    for (const language of SUPPORTED_DOCS_LANGUAGE_CODES) {
      expect({
        language,
        templates: typeof TEMPLATE_COUNT_WORDS[language]?.[TEMPLATES.length],
        switches: typeof SWITCH_COUNT_WORDS[language]?.[SWITCHES.length],
      }).toEqual({ language, templates: "string", switches: "string" });
    }
  });
});

describe("the English settings page's grouping rules", () => {
  const lead: string = ENGLISH_LINES[TEMPLATES_LEAD_LINE] as string;
  const grouping: string = ENGLISH_LINES[GROUPING_LINE] as string;
  const templates: string = TEMPLATE_COUNT_WORDS["en"]?.[
    TEMPLATES.length
  ] as string;
  const switches: string = SWITCH_COUNT_WORDS["en"]?.[
    SWITCHES.length
  ] as string;

  it("says how many ready-made rules there are, and the buttons that add them", () => {
    expect(lead).toContain(
      `**Start from a template.** A project with no grouping rules sees ${templates} ready-made rules in place of the empty list; once there are rules, **${GROUPING_RULE_COPY.templatesModalTitle}** on the card opens the same ${templates}. **${GROUPING_RULE_COPY.addRule}** saves one in a single click`,
    );
  });

  it("lists the ready-made rules with their time windows, in the order they are offered", () => {
    const windows: Record<number, string> = {
      10: "10 minutes",
      30: "30 minutes",
      60: "1 hour",
    };

    expect(
      tableRowsAfter(ENGLISH_LINES, TEMPLATES_LEAD_LINE).map(
        (row: string): Array<string> => {
          const cells: Array<string> = tableCells(row);

          return [cells[0] as string, cells[2] as string];
        },
      ),
    ).toEqual(
      TEMPLATES.map((template: GroupingRuleTemplate): Array<string> => {
        return [
          `**${template.name[KIND]}**`,
          windows[template.timeWindowMinutes] || "",
        ];
      }),
    );
  });

  it("asks the form's one question with its own answers, in order", () => {
    expect(grouping).toContain(
      `**${GROUPING_RULE_COPY.modeFieldTitle[KIND]}**: ${boldList(ANSWERS, " or ")}.`,
    );
  });

  it("names the switches Custom adds as the form draws them, and how many there are", () => {
    expect(grouping).toContain(
      `Custom adds a **Group By** step with the ${switches} switches underneath the answers: ${boldList(SWITCHES, " and ")}.`,
    );
  });
});

describe.each(
  SUPPORTED_DOCS_LANGUAGE_CODES.filter((language: string): boolean => {
    return language !== "en";
  }),
)("%s: the settings page's grouping rules", (language: string) => {
  const lines: Array<string> = readPage(language, SETTINGS_PAGE).split("\n");
  const lead: string = lines[TEMPLATES_LEAD_LINE] as string;
  const grouping: string = lines[GROUPING_LINE] as string;

  it("says how many ready-made rules there are, twice, as the English line does", () => {
    const word: string = TEMPLATE_COUNT_WORDS[language]?.[
      TEMPLATES.length
    ] as string;

    expect({ language, word, said: timesSaid(lead, word) >= 2 }).toEqual({
      language,
      word,
      said: true,
    });
    expect(lead).toContain(
      bold(language, GROUPING_RULE_COPY.templatesModalTitle),
    );
  });

  it("lists every ready-made rule as its Dashboard names it, with its time window, in order", () => {
    const rows: Array<Array<string>> = tableRowsAfter(
      lines,
      TEMPLATES_LEAD_LINE,
    ).map(tableCells);

    expect(
      rows.map((cells: Array<string>): string => {
        return cells[0] as string;
      }),
    ).toEqual(
      TEMPLATES.map((template: GroupingRuleTemplate): string => {
        return bold(language, template.name[KIND]);
      }),
    );
    expect(
      rows.map((cells: Array<string>): number => {
        return Number(toLatinDigits(cells[2] as string).match(NUMBER)?.[0]);
      }),
    ).toEqual(
      TEMPLATES.map((template: GroupingRuleTemplate): number => {
        return windowNumber(template.timeWindowMinutes);
      }),
    );
  });

  it("names the form's answers, then the switches Custom adds and how many, as its Dashboard draws them", () => {
    const spans: Array<string> = boldSpans(grouping);
    const word: string = SWITCH_COUNT_WORDS[language]?.[
      SWITCHES.length
    ] as string;

    expect({
      language,
      question: grouping.includes(
        bold(language, GROUPING_RULE_COPY.modeFieldTitle[KIND]),
      ),
      answers: hasRun(
        spans,
        ANSWERS.map((answer: string): string => {
          return bold(language, answer);
        }),
      ),
      switches: hasRun(
        spans,
        SWITCHES.map((title: string): string => {
          return bold(language, title);
        }),
      ),
      howMany: timesSaid(grouping, word) >= 1,
    }).toEqual({
      language,
      question: true,
      answers: true,
      switches: true,
      howMany: true,
    });
  });
});

describe("the helpers", () => {
  it("find a run of bold spans only in order and side by side", () => {
    expect(hasRun(["**a**", "**b**", "**c**"], ["**b**", "**c**"])).toBe(true);
    expect(hasRun(["**a**", "**b**", "**c**"], ["**a**", "**c**"])).toBe(false);
    expect(hasRun(["**a**"], ["**a**", "**b**"])).toBe(false);
  });

  it("read a table's body rows, not its header", () => {
    expect(
      tableRowsAfter(
        ["Lead.", "", "| A | B |", "| - | - |", "| 1 | 2 |", "| 3 | 4 |", ""],
        0,
      ),
    ).toEqual(["| 1 | 2 |", "| 3 | 4 |"]);
  });

  it("read a window as its row states it, in any digits", () => {
    expect(windowNumber(60)).toBe(1);
    expect(windowNumber(30)).toBe(30);
    expect(Number(toLatinDigits("۳۰ دقیقه").match(NUMBER)?.[0])).toBe(30);
  });
});
