import {
  DEFAULT_DOCS_LANGUAGE,
  SUPPORTED_DOCS_LANGUAGE_CODES,
} from "../../../FeatureSet/Docs/Utils/I18n";
import { describe, expect, test } from "@jest/globals";
import { RUNNER_OLD_NAMES } from "Common/Tests/Helpers/OneWordPerThingRules";
import fs from "fs";
import path from "path";

/*
 * The Runners and Runner Credentials pages moved from Project Settings into
 * Runbooks. A doc that still sends the reader to "Settings → Runners" renders
 * perfectly and is wrong — and there are seventeen copies of each page, most
 * of which nobody on the team can proofread. So this reads all of them.
 *
 * Two kinds of mention are allowed to keep the old location, both in the
 * upgrade guide: the "Dashboard pages moved" table of the 11 → 12 section,
 * which is a record of where the pages were in 12 and 13, and the note about
 * the move itself — it gives the old URLs (they redirect) and quotes the
 * "Project Settings > Runners" an older Runner image still prints.
 */

const CONTENT_DIR: string = path.resolve(
  __dirname,
  "../../../FeatureSet/Docs/Content",
);

const LANGUAGES: Array<string> = [...SUPPORTED_DOCS_LANGUAGE_CODES];

const UPGRADING_PAGE: string = "installation/upgrading.md";

const OLD_RUNNERS_URL: string = "…/settings/runners";
const OLD_CREDENTIALS_URL: string = "…/settings/runner-credentials";
const NEW_RUNNERS_URL: string = "…/runbooks/runners";
const NEW_CREDENTIALS_URL: string = "…/runbooks/runner-credentials";

const OLD_SETTINGS_URL: RegExp = /settings\/runner(s|-credentials)\b/;

/*
 * "Settings → Runners" and its variants, in English. Translated pages are
 * checked against their own words for Settings below.
 */
const ENGLISH_SETTINGS_PATH: RegExp =
  /Settings\*{0,2}\s*(?:→|->|>)\s*\*{0,2}Runner/;

/*
 * What each locale's docs call Project Settings in a navigation path. A path
 * that starts with one of these and then names Runners, Runbook agents (the
 * page's title in most locales until #22161) or their credentials is the old
 * location. A Persian page points "←" from a step in Persian words (#7611).
 */
const SETTINGS_WORDS: Record<string, Array<string>> = {
  da: ["Indstillinger"],
  de: ["Einstellungen"],
  es: ["Ajustes", "Configuración"],
  fa: ["تنظیمات"],
  fr: ["Paramètres"],
  hi: ["सेटिंग्स"],
  it: ["Impostazioni"],
  ja: ["設定"],
  ko: ["설정"],
  nl: ["Instellingen"],
  no: ["Innstillinger"],
  pt: ["Configurações", "Definições"],
  ru: ["Настройки"],
  sv: ["Inställningar"],
  "zh-CN": ["设置"],
  "zh-TW": ["設定"],
};

const RUNNER_PAGE_WORDS: string =
  "(?:Runner|Runbook|Agent|agent|エージェント|에이전트|러너|代理|एजेंट|Агент|Credential)";

type SettingsPathPatternFunction = (language: string) => RegExp;

const settingsPathPattern: SettingsPathPatternFunction = (
  language: string,
): RegExp => {
  const words: Array<string> = [
    "Settings",
    ...(SETTINGS_WORDS[language] ?? []),
  ];

  return new RegExp(
    `(?:${words.join("|")})\\*{0,2}\\s*(?:→|←|->|>)\\s*\\*{0,2}${RUNNER_PAGE_WORDS}`,
  );
};

type ListPagesFunction = (directory: string) => Array<string>;

const listPages: ListPagesFunction = (directory: string): Array<string> => {
  return fs
    .readdirSync(directory, { withFileTypes: true })
    .flatMap((entry: fs.Dirent): Array<string> => {
      const entryPath: string = path.join(directory, entry.name);

      if (entry.isDirectory()) {
        return listPages(entryPath);
      }

      return entry.name.endsWith(".md") ? [entryPath] : [];
    });
};

type ReadPageFunction = (language: string, page: string) => string;

const readPage: ReadPageFunction = (language: string, page: string): string => {
  return fs.readFileSync(path.join(CONTENT_DIR, language, page), "utf8");
};

interface Mention {
  page: string;
  line: number;
  text: string;
}

type FindMentionsFunction = (
  language: string,
  pattern: RegExp,
) => Array<Mention>;

const findMentions: FindMentionsFunction = (
  language: string,
  pattern: RegExp,
): Array<Mention> => {
  const languageDirectory: string = path.join(CONTENT_DIR, language);
  const mentions: Array<Mention> = [];

  for (const file of listPages(languageDirectory)) {
    fs.readFileSync(file, "utf8")
      .split("\n")
      .forEach((text: string, index: number) => {
        if (pattern.test(text)) {
          mentions.push({
            page: path
              .relative(languageDirectory, file)
              .split(path.sep)
              .join("/"),
            line: index + 1,
            // Whole line: the allow-list reads URLs that sit far along it.
            text: text.trim(),
          });
        }
      });
  }

  return mentions;
};

/*
 * A row of the historical "Dashboard pages moved" table: it names the old
 * Runbooks → Settings → Agents URL the page had in 11, which nothing else does.
 */
type IsHistoricalRowFunction = (text: string) => boolean;

const isHistoricalRow: IsHistoricalRowFunction = (text: string): boolean => {
  return (
    text.startsWith("|") &&
    (text.includes("…/runbooks/settings/agents") ||
      text.includes("…/runbooks/settings/credentials"))
  );
};

/*
 * The note that announces the move: the one place that sets the old URL
 * beside the new one. It also quotes the old menu path, as the log line an
 * older Runner image prints.
 */
const isMoveNote: IsHistoricalRowFunction = (text: string): boolean => {
  return text.includes(OLD_RUNNERS_URL) && text.includes(NEW_RUNNERS_URL);
};

type IsAllowedMentionFunction = (mention: Mention) => boolean;

const isAllowedMention: IsAllowedMentionFunction = (
  mention: Mention,
): boolean => {
  return (
    mention.page === UPGRADING_PAGE &&
    (isHistoricalRow(mention.text) || isMoveNote(mention.text))
  );
};

describe("the suite reads the docs it claims to", () => {
  test("there are seventeen languages, English among them", () => {
    expect(LANGUAGES).toHaveLength(17);
    expect(LANGUAGES).toContain(DEFAULT_DOCS_LANGUAGE);
    expect(DEFAULT_DOCS_LANGUAGE).toBe("en");
  });

  test("every translated language has its word for Settings listed", () => {
    expect(Object.keys(SETTINGS_WORDS).sort()).toEqual(
      LANGUAGES.filter((language: string): boolean => {
        return language !== DEFAULT_DOCS_LANGUAGE;
      }).sort(),
    );
  });

  test.each(LANGUAGES)(
    "%s has the pages that name the Runners page",
    (language: string) => {
      for (const page of [
        UPGRADING_PAGE,
        "runbooks/agents.md",
        "runbooks/authoring.md",
        "ai/ai-agent.md",
      ]) {
        expect(fs.existsSync(path.join(CONTENT_DIR, language, page))).toBe(
          true,
        );
      }
    },
  );

  test.each([
    ["de", "Prüfen Sie unter **Einstellungen → Runbook-Agents**, ob"],
    ["ja", "**設定** > **Runbook エージェント** page"],
    ["ru", "Проверьте в **Настройки → Агенты runbook-ов**"],
    ["ko", "**설정 → 러너** 에서"],
    ["fr", "sous **Paramètres → Runners**."],
    ["zh-TW", "請到 **設定 → Runners** 下確認"],
    ["fa", "زیر **تنظیمات ← Runnerها** بررسی کنید"],
    ["en", "under **Settings** > **Runners** and"],
  ])(
    "the %s pattern catches an old-location sentence",
    (language: string, sentence: string) => {
      expect(settingsPathPattern(language).test(sentence)).toBe(true);
    },
  );

  test.each([
    ["de", "unter **Runbooks → Runner**, ob"],
    ["ja", "**Runbook → Runner** に移動して"],
    ["ru", "**Настройки → ИИ → Агенты ИИ**"],
    ["en", "under **Runbooks → Runners**"],
    ["en", "Project Settings → AI → AI Features"],
    ["fa", "زیر **رانبوک‌ها ← Runnerها** بررسی کنید"],
  ])(
    "the %s pattern leaves a current sentence alone",
    (language: string, sentence: string) => {
      expect(settingsPathPattern(language).test(sentence)).toBe(false);
    },
  );
});

describe("no docs page sends the reader to Project Settings for a Runner", () => {
  test.each(LANGUAGES)(
    "%s names a Settings path to Runners only in the upgrade guide's history",
    (language: string) => {
      const mentions: Array<Mention> = findMentions(
        language,
        settingsPathPattern(language),
      ).filter((mention: Mention): boolean => {
        return !isAllowedMention(mention);
      });

      expect(mentions).toEqual([]);
    },
  );

  test.each(LANGUAGES)(
    "%s links the old Settings URLs only from the upgrade guide",
    (language: string) => {
      const pages: Array<string> = Array.from(
        new Set(
          findMentions(language, OLD_SETTINGS_URL).map(
            (mention: Mention): string => {
              return mention.page;
            },
          ),
        ),
      );

      expect(pages).toEqual([UPGRADING_PAGE]);
    },
  );

  test("the English pattern finds nothing outside the history in any language", () => {
    // A translated page that left an English sentence in place is still wrong.
    for (const language of LANGUAGES) {
      const mentions: Array<Mention> = findMentions(
        language,
        ENGLISH_SETTINGS_PATH,
      ).filter((mention: Mention): boolean => {
        return !isAllowedMention(mention);
      });

      expect({ language, mentions }).toEqual({ language, mentions: [] });
    }
  });
});

describe("the upgrade guide records the move in every language", () => {
  test.each(LANGUAGES)(
    "%s gives the new URLs and says the old ones redirect",
    (language: string) => {
      const lines: Array<string> = readPage(language, UPGRADING_PAGE).split(
        "\n",
      );

      // The "Other changes in 14" bullet: old and new URLs in one item.
      const bullet: string | undefined = lines
        .map((line: string, index: number): string => {
          // A bullet may wrap; join it with its continuation lines.
          if (!line.startsWith("- ")) {
            return "";
          }
          const continuation: Array<string> = [];
          for (
            let next: number = index + 1;
            next < lines.length && lines[next]!.startsWith("  ");
            next++
          ) {
            continuation.push(lines[next]!.trim());
          }
          return [line, ...continuation].join(" ");
        })
        .find((item: string): boolean => {
          return (
            item.includes(NEW_RUNNERS_URL) &&
            item.includes(NEW_CREDENTIALS_URL) &&
            item.includes(OLD_RUNNERS_URL) &&
            item.includes(OLD_CREDENTIALS_URL)
          );
        });

      expect(bullet).toBeDefined();
      // It is a headed bullet, like its neighbours.
      expect(bullet!.startsWith("- **")).toBe(true);
      /*
       * The log line an older Runner image prints is quoted as printed, in
       * English, so the reader can match it against their own logs.
       */
      expect(bullet).toContain("Project Settings > Runners");
    },
  );

  test.each(LANGUAGES)(
    "%s keeps the 11 → 12 table as the record it is, with a pointer after it",
    (language: string) => {
      const page: string = readPage(language, UPGRADING_PAGE);
      const lines: Array<string> = page.split("\n");

      const historicalRows: Array<string> = lines.filter(isHistoricalRow);

      // Runners and Runner Credentials: one row each, URLs untouched.
      expect(historicalRows).toHaveLength(2);
      expect(historicalRows[0]).toContain(OLD_RUNNERS_URL);
      expect(historicalRows[1]).toContain(OLD_CREDENTIALS_URL);
      for (const row of historicalRows) {
        expect(row).not.toContain("…/runbooks/runners");
        expect(row).not.toContain("…/runbooks/runner-credentials");
      }

      // After the table, the reader is told the pages moved again in 14.
      const afterTable: string = lines
        .slice(lines.indexOf(historicalRows[1]!) + 1)
        .join("\n");
      const nextHeading: number = afterTable.search(/^#{2,3} /m);
      const restOfSection: string = afterTable.slice(
        0,
        nextHeading === -1 ? undefined : nextHeading,
      );

      expect(restOfSection).toContain(NEW_RUNNERS_URL);
      expect(restOfSection).toContain(NEW_CREDENTIALS_URL);
    },
  );

  test("the English bullet sits in Other changes in 14 and says what did not change", () => {
    const page: string = readPage(DEFAULT_DOCS_LANGUAGE, UPGRADING_PAGE);
    const start: number = page.indexOf("### Other changes in 14");
    const end: number = page.indexOf("\n### ", start + 1);

    expect(start).toBeGreaterThan(-1);

    const section: string = page.slice(start, end).replace(/\s+/g, " ");

    expect(section).toContain(
      "**Runners moved from Project Settings into Runbooks.**",
    );
    expect(section).toContain("**Runbooks → Runners** (`…/runbooks/runners`)");
    expect(section).toContain(
      "**Runbooks → Runners → Credentials** (`…/runbooks/runner-credentials`)",
    );
    expect(section).toContain("URLs redirect, so bookmarks keep working");
    expect(section).toContain(
      "Runners keep their ids, keys, capabilities and permissions",
    );
    // An older Runner image still prints the old menu path; say how to read it.
    expect(section).toContain('"Project Settings > Runners"');
  });

  test("the English pointer links to a heading that exists", () => {
    const page: string = readPage(DEFAULT_DOCS_LANGUAGE, UPGRADING_PAGE);

    expect(page).toContain("See [Other changes in 14](#other-changes-in-14).");
    expect(page).toContain("\n### Other changes in 14\n");
  });
});

describe("the English pages name the new location", () => {
  test.each([
    [
      "runbooks/agents.md",
      "Go to **Runbooks → Runners** and create a new Runner.",
    ],
    ["runbooks/agents.md", "Go back to **Runbooks → Runners**."],
    [
      "runbooks/authoring.md",
      "Add a Runner under **Runbooks → Runners** before relying on a Bash step.",
    ],
    ["ai/ai-agent.md", "Create a Runner under **Runbooks → Runners**"],
    ["ai/ai-agent.md", "shows as connected on the **Runbooks → Runners** page"],
    ["ai/github-app.md", "is online under **Runbooks → Runners**."],
    ["ai/ai-sre.md", "never appears under Runbooks → Runners."],
    [
      "ai/infrastructure-ai-agents.md",
      "It never appears under Runbooks → Runners,",
    ],
    [
      "telemetry/kubernetes-agent.md",
      "never appears under Runbooks → Runners:",
    ],
    [UPGRADING_PAGE, "(Or open the Runner in **Runbooks → Runners** and use"],
    [UPGRADING_PAGE, "1. Create a Runner under **Runbooks → Runners** and"],
    [
      UPGRADING_PAGE,
      "The **AI Access** page's old address opens **Runbooks → Runners**.",
    ],
  ])("%s says: %s", (page: string, sentence: string) => {
    expect(
      readPage(DEFAULT_DOCS_LANGUAGE, page).replace(/\s+/g, " "),
    ).toContain(sentence);
  });
});

/*
 * A Runner was a Runbook Agent before release 12, and the docs of most
 * languages went on calling it that: French in some 170 lines, headings and
 * steps among them, beside a Dashboard whose newer sentences said Runner
 * (#22161). English itself said "the agent" for one on the page about them.
 */
describe("a Runner has one name in the docs of every language", () => {
  const FENCE: RegExp = /^\s*(?:```|~~~)/;
  // Code, and the addresses of links, keep the names the server answers to.
  const CODE_OR_ADDRESS: RegExp = /`[^`]*`|\]\([^)]*\)/g;
  const ENGLISH_OLD_NAME: RegExp = /runbook[- ]?agent/i;

  // A page's lines as a reader reads them: a line of a code block is empty.
  function proseLines(language: string, page: string): Array<string> {
    let inCode: boolean = false;

    return readPage(language, page)
      .split("\n")
      .map((line: string): string => {
        if (FENCE.test(line)) {
          inCode = !inCode;
          return "";
        }

        return inCode ? "" : line.replace(CODE_OR_ADDRESS, " ");
      });
  }

  interface ProseLine {
    page: string;
    index: number;
    text: string;
  }

  // Every line of a folder's pages, those of a page in the language asked for.
  function proseUnder(language: string, folder: string): Array<ProseLine> {
    const root: string = path.join(CONTENT_DIR, DEFAULT_DOCS_LANGUAGE);

    return listPages(path.join(root, folder)).flatMap(
      (file: string): Array<ProseLine> => {
        const page: string = path
          .relative(root, file)
          .split(path.sep)
          .join("/");

        return proseLines(language, page).map(
          (text: string, index: number): ProseLine => {
            return { page, index, text };
          },
        );
      },
    );
  }

  function whereItStands(line: ProseLine): string {
    return `${line.page}:${line.index + 1}`;
  }

  function asFound(line: ProseLine): string {
    return `${whereItStands(line)}: ${line.text.trim()}`;
  }

  function isOldName(language: string, text: string): boolean {
    return (
      ENGLISH_OLD_NAME.test(text) ||
      Boolean(RUNNER_OLD_NAMES[language]?.test(text))
    );
  }

  /*
   * Where the old name stays, for whoever looks for it: what a Runner was
   * called, on the page about Runners and in the Runbooks page's table of
   * words, and the upgrade to release 12, which renamed it.
   */
  const SAYS_WHAT_IT_WAS_CALLED: ReadonlyArray<[string, string]> = [
    ["runbooks/agents.md", "**Runner**"],
    ["runbooks/index.md", "| **Runner** |"],
  ];
  const UPGRADE_TO_12: RegExp = /11 (?:→|←) 12/;

  function saysWhatItWasCalled(line: ProseLine): boolean {
    return SAYS_WHAT_IT_WAS_CALLED.some(
      ([page, sentence]: [string, string]): boolean => {
        return page === line.page && line.text.includes(sentence);
      },
    );
  }

  function linesOfTheUpgradeTo12(language: string): Set<number> {
    const lines: Array<string> = readPage(language, UPGRADING_PAGE).split("\n");
    const start: number = lines.findIndex((line: string): boolean => {
      return line.startsWith("## ") && UPGRADE_TO_12.test(line);
    });
    const end: number = lines.findIndex(
      (line: string, index: number): boolean => {
        return index > start && line.startsWith("## ");
      },
    );
    // Its row in the table of upgrades, and its section.
    const kept: Set<number> = new Set<number>([
      lines.findIndex((line: string): boolean => {
        return line.startsWith("| [") && UPGRADE_TO_12.test(line);
      }),
    ]);

    expect(start).toBeGreaterThan(0);
    expect(end).toBeGreaterThan(start);

    for (let index: number = start; index < end; index++) {
      kept.add(index);
    }

    return kept;
  }

  test.each(LANGUAGES)(
    "%s calls it a runbook agent only where it says what a Runner was called",
    (language: string) => {
      const upgradeTo12: Set<number> = linesOfTheUpgradeTo12(language);
      const oldNames: Array<ProseLine> = proseUnder(language, "").filter(
        (line: ProseLine): boolean => {
          return (
            isOldName(language, line.text) &&
            !(line.page === UPGRADING_PAGE && upgradeTo12.has(line.index))
          );
        },
      );

      expect(
        oldNames
          .filter((line: ProseLine): boolean => {
            return !saysWhatItWasCalled(line);
          })
          .map(asFound),
      ).toEqual([]);
      expect(oldNames).toHaveLength(SAYS_WHAT_IT_WAS_CALLED.length);
    },
  );

  /*
   * "Agent" alone. On the pages about runbooks it is the Kubernetes agent,
   * or an AI agent: a translation says it where its English line does.
   */
  const AGENT_WORDS: Readonly<Record<string, RegExp>> = {
    da: /(?<!\p{L})agent/iu,
    de: /(?<!\p{L})agent/iu,
    es: /(?<!\p{L})agent/iu,
    // Not the operating system's, سیستم‌عامل.
    fa: /(?<!سیستم[\u200c ]?)عامل/,
    fr: /(?<!\p{L})agent/iu,
    hi: /एजेंट/,
    it: /(?<!\p{L})agent/iu,
    ja: /エージェント/,
    ko: /에이전트/,
    nl: /(?<!\p{L})agent/iu,
    no: /(?<!\p{L})agent/iu,
    pt: /(?<!\p{L})agent/iu,
    ru: /агент/i,
    sv: /(?<!\p{L})agent/iu,
    "zh-CN": /代理/,
    "zh-TW": /代理程式/,
  };
  const ENGLISH_AGENT: RegExp = /\bagents?\b/i;
  // 代理 is Chinese for a proxy as well.
  const ENGLISH_AGENT_OR_PROXY: RegExp = /\bagent|\bprox(?:y|ies)\b/i;

  test("every translated language has its word for an agent listed", () => {
    expect(Object.keys(AGENT_WORDS).sort()).toEqual(
      Object.keys(SETTINGS_WORDS).sort(),
    );
  });

  test.each(Object.keys(AGENT_WORDS))(
    "%s says agent on the pages about runbooks only where the English does",
    (language: string) => {
      const english: Map<string, string> = new Map<string, string>(
        proseUnder(DEFAULT_DOCS_LANGUAGE, "runbooks").map(
          (line: ProseLine): [string, string] => {
            return [whereItStands(line), line.text];
          },
        ),
      );
      const agents: Array<ProseLine> = proseUnder(language, "runbooks").filter(
        (line: ProseLine): boolean => {
          return AGENT_WORDS[language]!.test(line.text);
        },
      );

      expect(
        agents
          .filter((line: ProseLine): boolean => {
            return !ENGLISH_AGENT_OR_PROXY.test(
              english.get(whereItStands(line)) ?? "",
            );
          })
          .map(asFound),
      ).toEqual([]);
      // Both sentences about the old name say it: the word above is the page's.
      expect(agents.length).toBeGreaterThanOrEqual(
        SAYS_WHAT_IT_WAS_CALLED.length,
      );
    },
  );

  test("the English pages about runbooks call another thing an agent, never a Runner", () => {
    // The Kubernetes agent, an AI agent, the old name, and the containers that still run under it.
    const anotherAgent: RegExp =
      /\b(?:Kubernetes|AI|Runbook) agents?\b|\ba small agent you run\b|\bagents that have not been redeployed\b/gi;

    expect(
      proseUnder(DEFAULT_DOCS_LANGUAGE, "runbooks")
        .filter((line: ProseLine): boolean => {
          return ENGLISH_AGENT.test(line.text.replace(anotherAgent, " "));
        })
        .map(asFound),
    ).toEqual([]);
  });

  test.each(LANGUAGES)(
    "%s titles the page, and its line in the menu, as the Dashboard's menu does",
    (language: string) => {
      const featureSet: string = path.resolve(__dirname, "../../../FeatureSet");
      const dashboard: Record<string, string> = JSON.parse(
        fs.readFileSync(
          path.join(featureSet, "Dashboard/src/Locales", `${language}.json`),
          "utf8",
        ),
      );
      const docsMenu: { navLinks: Record<string, string> } = JSON.parse(
        fs.readFileSync(
          path.join(featureSet, "Docs/Locales", `${language}.json`),
          "utf8",
        ),
      );

      expect(docsMenu.navLinks["Runners"]).toBe(dashboard["Runners"]);
      expect(readPage(language, "runbooks/agents.md").split("\n")[0]).toBe(
        `# ${dashboard["Runners"]}`,
      );
    },
  );
});
