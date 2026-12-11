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
import { escapeRegExp, toLatinDigits } from "./DocsTranslationChecks";
import Project from "Common/Models/DatabaseModels/Project";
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
 * #13428 also added a third switch to Incidents → Settings → Linked Alerts,
 * which resolves an incident once its linked alerts are, and the settings
 * page and Linked Alerts still described two.
 *
 * These read both from their source - GroupingRuleSetup's templates and
 * answers, the Group By step of the incident grouping rule page, the
 * switches of the Linked Alerts card and their Project columns - and hold
 * the English pages and every translation to them: each names the Dashboard
 * as its own Dashboard draws it, on the English page's lines, and says how
 * many there are. A template, an answer or a switch the product gains fails
 * here until every language names it.
 */

const SETTINGS_PAGE: string = "incidents/settings";
const LINKED_ALERTS_PAGE: string = "incidents/linked-alerts";

const KIND: GroupingRuleKind = GroupingRuleKind.Incident;

const INCIDENT_GROUPING_RULES_PAGE: string =
  "Pages/Incidents/Settings/IncidentGroupingRules.tsx";
const LINKED_ALERTS_SETTINGS_PAGE: string =
  "Pages/Incidents/Settings/IncidentLinkedAlertsSettings.tsx";

// A field of the grouping rule form's Group By step, by its title: the step's switches.
const GROUP_BY_SWITCH_TITLE: RegExp =
  /title: "([^"\n]+)",\n\s*stepId: "group-by",/g;

// A switch of the Linked Alerts card: the Project column it saves, and its title.
const LINKED_ALERTS_SWITCH: RegExp =
  /column: "([^"\n]+)",\n\s*title: "([^"\n]+)",/g;

// The columns the Linked Alerts page says it edits (LINKED_ALERTS_FIELDS).
const LINKED_ALERTS_FIELDS: RegExp =
  /export const LINKED_ALERTS_FIELDS:[^=]*=\s*\[([^\]]*)\]/;
const QUOTED: RegExp = /"([^"\n]+)"/g;

// Every **bold** span of a piece of markdown, in order.
const BOLD: RegExp = /\*\*([^*\n]+?)\*\*/g;

// A table cell's number, as it states it: 30, 1. A translation may write its digits.
const NUMBER: RegExp = /\d+/;

/*
 * Languages that do not set a count apart with spaces, or join a particle
 * to it: a count is found where it is written. Every other language's count
 * is a word of its own, so "tre" is never read in "tredje" or "altre".
 */
const UNSPACED_LANGUAGES: ReadonlyArray<string> = [
  "ja",
  "ko",
  "zh-CN",
  "zh-TW",
];

/*
 * How each language says the counts the pages state, as the sentence that
 * states them writes them: the ready-made rules ("sees six ready-made
 * rules ... the same six"), the switches Custom adds ("the seven
 * switches") and the Linked Alerts switches ("Three project switches"). A
 * count the product changes is missing here, and fails, until the pages
 * and this list say the new one.
 */
const TEMPLATE_COUNT_WORDS: Record<string, Record<number, string>> = {
  en: { 6: "six", 7: "seven" },
  da: { 6: "seks", 7: "syv" },
  de: { 6: "sechs", 7: "sieben" },
  es: { 6: "seis", 7: "siete" },
  fa: { 6: "شش", 7: "هفت" },
  fr: { 6: "six", 7: "sept" },
  hi: { 6: "छह", 7: "सात" },
  it: { 6: "sei", 7: "sette" },
  ja: { 6: "6 つ", 7: "7 つ" },
  ko: { 6: "여섯 개", 7: "일곱 개" },
  nl: { 6: "zes", 7: "zeven" },
  no: { 6: "seks", 7: "sju" },
  pt: { 6: "seis", 7: "sete" },
  ru: { 6: "шесть", 7: "семь" },
  sv: { 6: "sex", 7: "sju" },
  "zh-CN": { 6: "六条", 7: "七条" },
  "zh-TW": { 6: "六條", 7: "七條" },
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

const LINKED_ALERT_SWITCH_COUNT_WORDS: Record<
  string,
  Record<number, string>
> = {
  en: { 3: "three" },
  da: { 3: "tre" },
  de: { 3: "drei" },
  es: { 3: "tres" },
  fa: { 3: "سه" },
  fr: { 3: "trois" },
  hi: { 3: "तीन" },
  it: { 3: "tre" },
  ja: { 3: "3 つ" },
  ko: { 3: "세 개" },
  nl: { 3: "drie" },
  no: { 3: "tre" },
  pt: { 3: "três" },
  ru: { 3: "три" },
  sv: { 3: "tre" },
  "zh-CN": { 3: "三个" },
  "zh-TW": { 3: "三個" },
};

// A switch of Incidents → Settings → Linked Alerts, as the card draws it and the Project stores it.
interface LinkedAlertSwitch {
  column: string;
  title: string;
  isOnForNewProjects: boolean;
}

const TRANSLATIONS: Array<string> = SUPPORTED_DOCS_LANGUAGE_CODES.filter(
  (language: string): boolean => {
    return language !== "en";
  },
);

function pageLines(language: string, page: string): Array<string> {
  return readPage(language, page).split("\n");
}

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

// How many times this language's text says `word`, whatever its case.
function timesSaid(language: string, text: string, word: string): number {
  if (UNSPACED_LANGUAGES.includes(language)) {
    return text.toLowerCase().split(word.toLowerCase()).length - 1;
  }

  const asAWord: RegExp = new RegExp(
    `(?<![\\p{L}\\p{M}])${escapeRegExp(word)}(?![\\p{L}\\p{M}])`,
    "giu",
  );

  return Array.from(text.matchAll(asAWord)).length;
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
 * The index of the one line of the English page that starts with `start`.
 * Every translation keeps it on the same line (the docs README's
 * line-for-line rule), so the same index finds it in each.
 */
function englishLineStarting(page: string, start: string): number {
  const indexes: Array<number> = pageLines("en", page)
    .map((line: string, index: number): number => {
      return line.startsWith(start) ? index : -1;
    })
    .filter((index: number): boolean => {
      return index >= 0;
    });

  expect({ page, start, lines: indexes.length }).toEqual({
    page,
    start,
    lines: 1,
  });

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

// The items of the first list after line `after` of a page.
function listItemsAfter(lines: Array<string>, after: number): Array<string> {
  let at: number = after + 1;

  while (at < lines.length && (lines[at] as string).trim() === "") {
    at++;
  }

  const items: Array<string> = [];

  while (at < lines.length && (lines[at] as string).startsWith("- ")) {
    items.push(lines[at] as string);
    at++;
  }

  return items;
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

// The Linked Alerts card's switches, in the order it draws them.
function linkedAlertSwitches(): Array<LinkedAlertSwitch> {
  const project: Project = new Project();

  return Array.from(
    readDashboardSource(LINKED_ALERTS_SETTINGS_PAGE).matchAll(
      LINKED_ALERTS_SWITCH,
    ),
  ).map((match: RegExpMatchArray): LinkedAlertSwitch => {
    const column: string = match[1] as string;

    return {
      column: column,
      title: match[2] as string,
      isOnForNewProjects:
        project.getTableColumnMetadata(column).defaultValue === true,
    };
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

function capitalized(word: string): string {
  return `${word.charAt(0).toUpperCase()}${word.slice(1)}`;
}

const TEMPLATES: Array<GroupingRuleTemplate> = GROUPING_RULE_TEMPLATES;

const ANSWERS: Array<string> = GROUPING_MODE_OPTIONS.map(
  (option: GroupingModeOption): string => {
    return option.title;
  },
);

const SWITCHES: Array<string> = groupBySwitches();

const LINKED_ALERT_SWITCHES: Array<LinkedAlertSwitch> = linkedAlertSwitches();

// The lines that state them, on the English pages and in every translation.
const TEMPLATES_LEAD_LINE: number = englishLineStarting(
  SETTINGS_PAGE,
  "**Start from a template.**",
);
const GROUPING_LINE: number = englishLineStarting(
  SETTINGS_PAGE,
  `- **${GROUPING_RULE_COPY.groupingStepTitle}** — **${GROUPING_RULE_COPY.modeFieldTitle[KIND]}**:`,
);

/*
 * The sentence each page opens its Linked Alerts switches with, the line
 * under the section's heading: the list of switches follows it.
 */
const LINKED_ALERT_SWITCHES_LEAD_LINES: Record<string, number> = {
  [SETTINGS_PAGE]:
    englishLineStarting(SETTINGS_PAGE, "## Linked alert switches") + 2,
  [LINKED_ALERTS_PAGE]:
    englishLineStarting(
      LINKED_ALERTS_PAGE,
      "## Keeping alert states in step with the incident",
    ) + 2,
};

const LINKED_ALERT_SWITCH_PAGES: Array<string> = [
  SETTINGS_PAGE,
  LINKED_ALERTS_PAGE,
];

describe("the incident grouping rule form, as the source has it", () => {
  it("offers seven ready-made rules, seven answers and a Group By step of seven switches", () => {
    // #13428 added a rule, an answer and a switch for the affected resource; #13248 added a flapping-protection template.
    expect(
      TEMPLATES.map((template: GroupingRuleTemplate): string => {
        return template.name[KIND];
      }),
    ).toContain("Group incidents on the same affected resource");
    expect(
      TEMPLATES.map((template: GroupingRuleTemplate): string => {
        return template.name[KIND];
      }),
    ).toContain("Consolidate flapping incidents");
    expect(ANSWERS).toContain("Affected Resource");
    expect(SWITCHES).toContain("Group By Affected Resource");

    expect(TEMPLATES).toHaveLength(7);
    expect(ANSWERS).toHaveLength(7);
    expect(SWITCHES).toHaveLength(7);

    // The step those switches are on, which Custom adds.
    expect(readDashboardSource(INCIDENT_GROUPING_RULES_PAGE)).toContain(
      'title: "Group By",\n            id: "group-by"',
    );
  });

  it("has a word for each count the pages state, in every language", () => {
    for (const language of SUPPORTED_DOCS_LANGUAGE_CODES) {
      expect({
        language,
        templates: typeof TEMPLATE_COUNT_WORDS[language]?.[TEMPLATES.length],
        switches: typeof SWITCH_COUNT_WORDS[language]?.[SWITCHES.length],
        linkedAlertSwitches:
          typeof LINKED_ALERT_SWITCH_COUNT_WORDS[language]?.[
            LINKED_ALERT_SWITCHES.length
          ],
      }).toEqual({
        language,
        templates: "string",
        switches: "string",
        linkedAlertSwitches: "string",
      });
    }
  });
});

describe("the English settings page's grouping rules", () => {
  const lines: Array<string> = pageLines("en", SETTINGS_PAGE);
  const lead: string = lines[TEMPLATES_LEAD_LINE] as string;
  const grouping: string = lines[GROUPING_LINE] as string;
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
      tableRowsAfter(lines, TEMPLATES_LEAD_LINE).map(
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

describe.each(TRANSLATIONS)(
  "%s: the settings page's grouping rules",
  (language: string) => {
    const lines: Array<string> = pageLines(language, SETTINGS_PAGE);
    const lead: string = lines[TEMPLATES_LEAD_LINE] as string;
    const grouping: string = lines[GROUPING_LINE] as string;

    it("says how many ready-made rules there are, twice, as the English line does", () => {
      const word: string = TEMPLATE_COUNT_WORDS[language]?.[
        TEMPLATES.length
      ] as string;

      expect({
        language,
        word,
        said: timesSaid(language, lead, word),
      }).toEqual({ language, word, said: 2 });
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
        howMany: timesSaid(language, grouping, word),
      }).toEqual({
        language,
        question: true,
        answers: true,
        switches: true,
        howMany: 1,
      });
    });
  },
);

describe("the Linked Alerts switches, as the source has them", () => {
  it("are the card's three switches, each saving the Project column of its own title", () => {
    const fields: Array<string> = Array.from(
      (
        readDashboardSource(LINKED_ALERTS_SETTINGS_PAGE).match(
          LINKED_ALERTS_FIELDS,
        )?.[1] || ""
      ).matchAll(QUOTED),
    ).map((match: RegExpMatchArray): string => {
      return match[1] as string;
    });
    const project: Project = new Project();

    // The page's own list of what it edits, and the switches it draws, agree.
    expect(
      LINKED_ALERT_SWITCHES.map((linkedSwitch: LinkedAlertSwitch): string => {
        return linkedSwitch.column;
      }),
    ).toEqual(fields);

    // #13428 added the third, which resolves the incident.
    expect(fields).toEqual([
      "acknowledgeLinkedAlertsWhenIncidentAcknowledged",
      "resolveLinkedAlertsWhenIncidentResolved",
      "resolveIncidentWhenAllLinkedAlertsResolved",
    ]);

    for (const linkedSwitch of LINKED_ALERT_SWITCHES) {
      expect({
        column: linkedSwitch.column,
        title: project.getTableColumnMetadata(linkedSwitch.column).title,
      }).toEqual({ column: linkedSwitch.column, title: linkedSwitch.title });
    }
  });

  it("start on for new projects but the third, which starts off", () => {
    expect(
      LINKED_ALERT_SWITCHES.map((linkedSwitch: LinkedAlertSwitch): boolean => {
        return linkedSwitch.isOnForNewProjects;
      }),
    ).toEqual([true, true, false]);
  });
});

describe("the English pages' Linked Alerts switches", () => {
  const three: string = LINKED_ALERT_SWITCH_COUNT_WORDS["en"]?.[
    LINKED_ALERT_SWITCHES.length
  ] as string;

  it.each(LINKED_ALERT_SWITCH_PAGES)(
    "%s names every switch by its title, in the card's order, and how many there are",
    (page: string) => {
      const lines: Array<string> = pageLines("en", page);
      const lead: number = LINKED_ALERT_SWITCHES_LEAD_LINES[page] as number;

      expect(lines[lead]).toContain(`${capitalized(three)} project switches`);
      expect(
        listItemsAfter(lines, lead).map((item: string): string => {
          return item.slice(0, item.indexOf(" — ") + 3);
        }),
      ).toEqual(
        LINKED_ALERT_SWITCHES.map((linkedSwitch: LinkedAlertSwitch): string => {
          return `- **${linkedSwitch.title}** — `;
        }),
      );
    },
  );

  it.each(LINKED_ALERT_SWITCH_PAGES)(
    "%s says which switches start on and that the third starts off",
    (page: string) => {
      const markdown: string = readPage("en", page);

      expect(markdown).toContain("The first two are on for new projects");
      expect(markdown).toContain("The third is off until you turn it on");
    },
  );

  it("Linked Alerts says when the third switch resolves an incident, and what it never does", () => {
    const markdown: string = readPage("en", LINKED_ALERTS_PAGE);

    for (const said of [
      "when a linked alert is resolved and every other alert linked to the incident is resolved already, the incident moves to your resolved state",
      "unless the incident is private or was declared without notifying them",
      '"Resolved automatically because all linked alerts were resolved."',
      "An alert linked to several incidents counts for each of them",
      "unlinking or deleting the last unresolved alert, or turning the switch on, resolves nothing",
    ]) {
      expect(markdown).toContain(said);
    }
  });
});

describe.each(TRANSLATIONS)(
  "%s: the Linked Alerts switches",
  (language: string) => {
    it.each(LINKED_ALERT_SWITCH_PAGES)(
      "%s names every switch as its Dashboard draws it, in the card's order, and how many there are",
      (page: string) => {
        const lines: Array<string> = pageLines(language, page);
        const lead: number = LINKED_ALERT_SWITCHES_LEAD_LINES[page] as number;
        const word: string = LINKED_ALERT_SWITCH_COUNT_WORDS[language]?.[
          LINKED_ALERT_SWITCHES.length
        ] as string;
        const items: Array<string> = listItemsAfter(lines, lead);

        expect({
          language,
          page,
          howMany: timesSaid(language, lines[lead] as string, word) >= 1,
          items: items.length,
        }).toEqual({
          language,
          page,
          howMany: true,
          items: LINKED_ALERT_SWITCHES.length,
        });

        LINKED_ALERT_SWITCHES.forEach(
          (linkedSwitch: LinkedAlertSwitch, index: number): void => {
            expect({
              language,
              page,
              switch: linkedSwitch.title,
              named: (items[index] || "").startsWith(
                `- ${bold(language, linkedSwitch.title)} `,
              ),
            }).toEqual({
              language,
              page,
              switch: linkedSwitch.title,
              named: true,
            });
          },
        );
      },
    );
  },
);

describe("the helpers", () => {
  it("find a run of bold spans only in order and side by side", () => {
    expect(hasRun(["**a**", "**b**", "**c**"], ["**b**", "**c**"])).toBe(true);
    expect(hasRun(["**a**", "**b**", "**c**"], ["**a**", "**c**"])).toBe(false);
    expect(hasRun(["**a**"], ["**a**", "**b**"])).toBe(false);
  });

  it("read a table's body rows, and a list's items, after a line", () => {
    expect(
      tableRowsAfter(
        ["Lead.", "", "| A | B |", "| - | - |", "| 1 | 2 |", "| 3 | 4 |", ""],
        0,
      ),
    ).toEqual(["| 1 | 2 |", "| 3 | 4 |"]);
    expect(listItemsAfter(["Lead:", "", "- a", "- b", "", "- c"], 0)).toEqual([
      "- a",
      "- b",
    ]);
  });

  it("read a window as its row states it, in any digits", () => {
    expect(windowNumber(60)).toBe(1);
    expect(windowNumber(30)).toBe(30);
    expect(Number(toLatinDigits("۳۰ دقیقه").match(NUMBER)?.[0])).toBe(30);
  });

  it("count a word only as a word where the language spaces its words", () => {
    expect(timesSaid("da", "den tredje", "tre")).toBe(0);
    expect(timesSaid("da", "Tre projektkontakter", "tre")).toBe(1);
    expect(timesSaid("it", "le altre regole", "tre")).toBe(0);
    expect(timesSaid("pt", "Três interruptores", "três")).toBe(1);
    expect(timesSaid("ru", "Три переключателя, третий", "три")).toBe(1);
    expect(timesSaid("zh-CN", "卡片上的三个项目开关", "三个")).toBe(1);
  });
});
