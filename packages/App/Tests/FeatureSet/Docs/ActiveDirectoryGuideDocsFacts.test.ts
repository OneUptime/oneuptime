import { describe, expect, test } from "@jest/globals";
import path from "path";
import Wildcard from "Common/Types/BaseDatabase/Wildcard";
import {
  DashboardTemplate,
  DashboardTemplateType,
  DashboardTemplates,
} from "Common/Types/Dashboard/DashboardTemplates";
import { JSONObject } from "Common/Types/JSON";
import {
  HostAlertTemplate,
  getAllHostAlertTemplates,
} from "Common/Types/Monitor/HostAlertTemplates";
import { DEFAULT_NTP_MAX_CLOCK_OFFSET_IN_MS } from "Common/Types/Monitor/NtpMonitor/NtpMonitorDefaults";
import {
  DETECTION_RULE_LIBRARY,
  DetectionRuleLibraryEntry,
  isRecommendedDetectionRule,
} from "Common/Types/SecurityEvent/DetectionRuleLibrary";
import {
  DictionaryEntryValue,
  DictionaryFilterOperator,
  buildDictionaryValue,
  getOperatorOption,
} from "Common/UI/Components/Dictionary/DictionaryFilterOperator";
import {
  WINDOWS_DIRECTORY_CHANNELS,
  WINDOWS_EVENT_CHANNEL_ATTRIBUTE,
  WINDOWS_EVENT_ID_ATTRIBUTE,
} from "Common/Utils/HostCollector/HostCollectorDefaultConfig";
import DocsNav, { NavGroup, NavLink } from "../../../FeatureSet/Docs/Utils/Nav";
import {
  DOCS_DIR,
  DOCS_LANGUAGES,
  DocsFence,
  readPage,
  scanPage,
} from "./DocsContentSupport";
import { drawnDashboardLabel, isDashboardLabel } from "./DocsDashboardLabels";

/*
 * What the Active Directory guide has a reader click, paste and expect, held
 * to the product in every language (#14357): a rule, an alert or a button of
 * another name leaves them looking for it. That the alert it describes opens
 * on the events it lists, and that its exception to a rule leaves out one
 * account alone, is held on the server (monitors_judge_what_is_sent and
 * windows_domain_rules_pg_ch).
 */

/*
 * js-yaml from Common/node_modules, as AiInvestigationsOnByDefaultDocs.test.ts
 * loads it and for the same reason: Common declares js-yaml 4, App declares no
 * YAML parser.
 */
interface JsYamlModule {
  load: (text: string) => unknown;
}

/* eslint-disable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */
const yaml: JsYamlModule = require(
  path.join(DOCS_DIR, "../../../Common/node_modules/js-yaml"),
);
/* eslint-enable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */

const PAGE: string = "telemetry/active-directory";
const ENGLISH: string = readPage("en", PAGE);

const BOLD: RegExp = /\*\*([^*]+)\*\*/g;

// Windows' own menus and choices, as its programs draw them in English.
const WORDS_OF_WINDOWS: Array<string> = [
  "Windows",
  "Computer Configuration → Policies → Windows Settings → Security Settings → Advanced Audit Policy Configuration",
  "Active Directory Users and Computers",
  "View → Advanced Features",
  "System → Policies",
  "Everyone",
  "Success",
  "This object and all descendant objects",
];

const ALERTS: Array<string> = getAllHostAlertTemplates().map(
  (template: HostAlertTemplate): string => {
    return template.name;
  },
);

const RULES: Array<string> = DETECTION_RULE_LIBRARY.map(
  (rule: DetectionRuleLibraryEntry): string => {
    return rule.title;
  },
);

const DASHBOARD: string = DashboardTemplates.find(
  (template: DashboardTemplate): boolean => {
    return template.type === DashboardTemplateType.ActiveDirectory;
  },
)!.name;

// What stays in English in every language.
const NAMES: Array<string> = [
  ...WORDS_OF_WINDOWS,
  ...ALERTS,
  ...RULES,
  DASHBOARD,
];

function boldIn(text: string): Array<string> {
  return Array.from(text.matchAll(BOLD)).map(
    (found: RegExpMatchArray): string => {
      return found[1]!;
    },
  );
}

// A label, or the way to a page, as the Dashboard draws it in a language.
function drawn(language: string, bold: string): string {
  if (NAMES.includes(bold)) {
    return bold;
  }

  if (bold === "Fleet-wide (All Hosts)") {
    return drawnDashboardLabel(language, "Fleet-wide ({{fleetLabel}})").replace(
      "{{fleetLabel}}",
      drawnDashboardLabel(language, "All Hosts"),
    );
  }

  return bold
    .split(" → ")
    .map((label: string): string => {
      expect([label, isDashboardLabel(label)]).toEqual([label, true]);

      return drawnDashboardLabel(language, label);
    })
    .join(language === "fa" ? " ← " : " → ");
}

function samplesOf(language: string): Array<Array<string>> {
  return scanPage(language, PAGE).fences.map(
    (fence: DocsFence): Array<string> => {
      return [fence.lang, fence.code];
    },
  );
}

function sampleIn(kind: string): string {
  const samples: Array<string> = samplesOf("en")
    .filter(([lang]: Array<string>): boolean => {
      return lang === kind;
    })
    .map(([, code]: Array<string>): string => {
      return code!.trim();
    });

  expect(samples).toHaveLength(1);

  return samples[0]!;
}

// The rows of the English table whose header holds a text.
function rowsUnder(header: string): Array<string> {
  const lines: Array<string> = ENGLISH.split("\n");
  const start: number = lines.findIndex((line: string): boolean => {
    return line.startsWith("|") && line.includes(header);
  });
  const rows: Array<string> = lines.slice(start + 2);

  return rows.slice(
    0,
    rows.findIndex((line: string): boolean => {
      return !line.startsWith("|");
    }),
  );
}

function ruleNamed(title: string): DetectionRuleLibraryEntry {
  return DETECTION_RULE_LIBRARY.find(
    (rule: DetectionRuleLibraryEntry): boolean => {
      return rule.title === title;
    },
  )!;
}

function detectionIn(text: string): JSONObject {
  return (yaml.load(text) as JSONObject)["detection"] as JSONObject;
}

describe("The Active Directory guide, against the product", () => {
  test("stands beside the pages on hosts, and is found as a guide", () => {
    const group: NavGroup = DocsNav.find((candidate: NavGroup): boolean => {
      return candidate.links.some((link: NavLink): boolean => {
        return link.url === "/docs/telemetry/hosts";
      });
    })!;

    expect(group.links).toContainEqual({
      title: "Active Directory",
      url: `/docs/${PAGE}`,
      isGuide: true,
    });
  });

  test("the line to paste is one filter for its events, and reads the logs they are in", () => {
    const line: string = sampleIn("text");
    const events: Array<string> = line.split(" OR ");
    const value: DictionaryEntryValue = buildDictionaryValue({
      operator: DictionaryFilterOperator.Matches,
      rawValue: line,
    });

    expect(events.length).toBeGreaterThan(1);
    expect(new Set(events).size).toBe(events.length);
    for (const event of events) {
      expect(event).toMatch(/^\d{4}$/);
    }
    expect(value).toEqual(new Wildcard<string>(events));
    expect(ENGLISH).toContain(
      `add the attribute \`${WINDOWS_EVENT_ID_ATTRIBUTE}\`, pick **${getOperatorOption(DictionaryFilterOperator.Matches).label}** and paste the line above`,
    );

    const logs: Array<string> = WINDOWS_DIRECTORY_CHANNELS.map(
      (log: { channel: string }): string => {
        return log.channel;
      },
    ).filter((channel: string): boolean => {
      return channel !== "DNS Server";
    });

    expect(ENGLISH).toContain(
      `Add \`${WINDOWS_EVENT_CHANNEL_ATTRIBUTE}\` the same way, with \`${logs.join(" OR ")}\`: the DNS server has a \`4012\` of its own`,
    );
  });

  test("the alerts, the dashboard and the rules it names are there to pick", () => {
    const listed: Array<string> =
      rowsUnder("What it tells you").flatMap(boldIn);

    expect(RULES).toEqual(expect.arrayContaining(listed));
    // A rule about a domain that the library gains is one more for the table.
    expect(listed).toEqual(
      expect.arrayContaining(
        RULES.filter((title: string): boolean => {
          return title.includes("Windows domain");
        }),
      ),
    );
    expect(boldIn(rowsUnder("What tells you").join("\n"))).toEqual([
      "Host Stopped Reporting",
      "High Filesystem Usage",
      "Windows Service Stopped",
    ]);
    expect(ENGLISH).toContain(`pick **${DASHBOARD}**`);
  });

  test("the exception to a rule still looks for what the rule looks for", () => {
    const { selection, ...added }: JSONObject = detectionIn(sampleIn("yaml"));
    const rule: DetectionRuleLibraryEntry = ruleNamed(
      "Password hashes of a Windows domain requested",
    );

    expect(selection).toEqual(detectionIn(rule.sigmaRuleYaml)["selection"]);
    expect(added).toEqual({
      filter_backup: { SubjectUserName: "svc-backup" },
      condition: "selection and not filter_backup",
    });
  });

  test("what it has a reader try is enough for each alert", () => {
    const guesses: DetectionRuleLibraryEntry = ruleNamed(
      "Brute force from one IP address",
    );

    expect([
      guesses.matchCountThreshold,
      guesses.evaluationIntervalInMinutes,
      isRecommendedDetectionRule(guesses),
    ]).toEqual([10, 5, true]);
    expect(ENGLISH).toContain(
      "Sign in ten times within five minutes with a wrong password",
    );
    expect(
      getAllHostAlertTemplates().find(
        (template: HostAlertTemplate): boolean => {
          return template.name === "Windows Service Stopped";
        },
      )!.summary,
    ).toContain("has not run for 5 minutes");
    expect(ENGLISH).toContain("opens an alert after about five minutes");
    expect(DEFAULT_NTP_MAX_CLOCK_OFFSET_IN_MS).toBe(1000);
    expect(ENGLISH).toContain("The default criteria alert at one second");
  });
});

describe.each(DOCS_LANGUAGES)(
  "The Active Directory guide, in %s",
  (language: string) => {
    test("names each button and page as the Dashboard draws it", () => {
      expect(boldIn(readPage(language, PAGE)).sort()).toEqual(
        boldIn(ENGLISH)
          .map((bold: string): string => {
            return drawn(language, bold);
          })
          .sort(),
      );
    });

    test("has the English page's commands and samples", () => {
      expect(samplesOf(language)).toEqual(samplesOf("en"));
    });

    test("is linked from what the hosts page says of a domain controller", () => {
      expect(
        readPage(language, "telemetry/hosts")
          .split("\n")
          .find((line: string): boolean => {
            return line.includes("`winlog.channel`");
          }),
      ).toContain(`[Active Directory](/docs/${PAGE})`);
    });
  },
);
