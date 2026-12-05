import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import {
  alignLocale,
  buildEnglishLocale,
  DASHBOARD_LOCALES_DIRECTORY,
  DASHBOARD_SHARED_TEXT_SOURCES,
  ENGLISH,
  findServerTextKeys,
  getDashboardSharedKeys,
  getLocalePath,
  listSourceFiles,
  LocaleDictionary,
  PLURAL_ONE_SUFFIX,
  readDashboardLocale,
  readLocale,
  REPOSITORY_ROOT,
  SERVER_TEXT_SOURCES,
  ServerTextKey,
  toLocaleText,
  TRANSLATED_LANGUAGES,
  withDashboardWordings,
} from "../../../Scripts/I18n/ServerLocales";
import MonitorSteps from "../../../Types/Monitor/MonitorSteps";
import MonitorType from "../../../Types/Monitor/MonitorType";
import ObjectID from "../../../Types/ObjectID";
import { createTranslator, Translator } from "../../../Types/Translator";
import { getDefaultStatusPageName } from "../../../Utils/GuidedSetup/StatusPageRecords";
import { getFirstOnCallPolicyName } from "../../../Utils/GuidedSetup/OnCallPolicyRecords";
import {
  getEveryNewAlertRuleDescription,
  getEveryNewAlertRuleName,
  getEveryNewIncidentRuleDescription,
  getEveryNewIncidentRuleName,
} from "../../../Types/OnCallDutyPolicy/EveryNewEventRules";
import { SECURITY_PLAYBOOK_ACTIONS } from "../../../Types/SecurityPlaybook/SecurityPlaybookAction";
import { getSecurityPlaybookApprovalActionTitle } from "../../../Utils/SecurityPlaybook/SecurityPlaybookApprovalWords";
import {
  getSharedNameMarksFor,
  SharedNameOption,
} from "../../../Types/Database/SharedNameMarks";
import { SharedNameKind } from "../../../Types/Database/SharedNames";
import {
  CLOUD_COST_BASES,
  CLOUD_COST_BASIS_DESCRIPTIONS,
  CloudCostBasis,
} from "../../../Types/Cloud/CloudCostBasis";
import {
  CLOUD_COST_REPORT_PERIOD_LABELS,
  CLOUD_COST_REPORT_SCOPE_LABELS,
  CLOUD_COST_REPORT_SKIP_REASON_LABELS,
  CloudCostReportBudgetLine,
  CloudCostReportContent,
  CloudCostReportLine,
  CloudCostReportPeriod,
  CloudCostReportScope,
  CloudCostReportSection,
  CloudCostReportUnusualDay,
} from "../../../Types/Cloud/CloudCostReport";
import {
  REPORT_CSV_ATTACHED,
  REPORT_GROUP_SECTION,
  REPORT_WHY_ADDRESS,
  REPORT_WHY_GROUP,
  REPORT_WHY_MEMBER,
  writeCloudCostReport,
} from "../../../Types/Cloud/CloudCostReportWords";
import {
  OnCallPassOnOutcome,
  OnCallPassOnRefusal,
  OnCallPassOnRule,
} from "../../../Types/OnCallDutyPolicy/OnCallPagePassOn";
import {
  describeOnCallPassOnRefusalInLanguage,
  describeOnCallPassOnResultInLanguage,
} from "../../../Types/OnCallDutyPolicy/OnCallPassOnWords";

/*
 * SENTENCES THE SERVER AND THE DASHBOARD BOTH WRITE (#7247).
 *
 * A new monitor's default criteria - each criteria's name and description,
 * and the title and description of the incident and alert it opens - and
 * the name a new status page starts with ("Acme Status") are written in
 * the language of the person the record is made for: by the Dashboard
 * (Create Monitor, the guided setups) and by the server when Ask AI sets
 * the monitor up or publishes the page (SetupTools). The same answers must make
 * the same record, so the server's locale set holds a copy of those
 * sentences that is never worded by hand: npm run i18n:server-sync copies
 * each language's wording from the Dashboard's file (withDashboardWordings).
 *
 * These hold that copy to the Dashboard's files, the shared sources to the
 * builders that write a new monitor's criteria, and the sync's helpers to
 * what they promise.
 */

const english: LocaleDictionary = readLocale(ENGLISH);
const keys: Array<ServerTextKey> = findServerTextKeys();
const sharedKeys: Set<string> = getDashboardSharedKeys(keys);

const MONITOR_TYPES: Array<MonitorType> = Object.values(
  MonitorType,
) as Array<MonitorType>;

// A translator that records what it is asked into `asked`, and words nothing.
const recordingTranslator: (asked: Set<string>) => Translator = (
  asked: Set<string>,
): Translator => {
  return createTranslator((text: string): string | undefined => {
    asked.add(text);
    return undefined;
  }, "de");
};

/*
 * Every sentence a new monitor's default criteria look up, for every
 * monitor type.
 */
const sentencesTheCriteriaLookUp: () => Set<string> = (): Set<string> => {
  const asked: Set<string> = new Set<string>();
  const recording: Translator = recordingTranslator(asked);

  for (const monitorType of MONITOR_TYPES) {
    MonitorSteps.getDefaultMonitorSteps({
      defaultMonitorStatusId: ObjectID.generate(),
      onlineMonitorStatusId: ObjectID.generate(),
      offlineMonitorStatusId: ObjectID.generate(),
      defaultIncidentSeverityId: ObjectID.generate(),
      defaultAlertSeverityId: ObjectID.generate(),
      warningAlertSeverityId: ObjectID.generate(),
      monitorType: monitorType,
      monitorName: "Acme Checkout",
      translator: recording,
    });
  }

  return asked;
};

// Every sentence the name a new status page starts with looks up.
const sentencesTheStatusPageNameLooksUp: () => Set<string> =
  (): Set<string> => {
    const asked: Set<string> = new Set<string>();

    getDefaultStatusPageName({
      translator: recordingTranslator(asked),
      projectName: "Acme",
    });

    return asked;
  };

/*
 * Every sentence the first on-call policy and its two catch-all rules look
 * up (#7995): the policy's name, each rule's name - for a named policy and
 * for one with none - and each rule's description.
 */
const sentencesTheFirstPolicyLooksUp: () => Set<string> = (): Set<string> => {
  const asked: Set<string> = new Set<string>();
  /*
   * One that words each sentence, so the name of a policy with none - a
   * value of the rule's sentence, worded in the sentence's language - is
   * looked up too.
   */
  const recording: Translator = createTranslator(
    (text: string): string | undefined => {
      asked.add(text);
      return `«${text}»`;
    },
    "de",
  );

  getFirstOnCallPolicyName(recording);

  for (const policyName of ["Payments on-call", undefined]) {
    getEveryNewIncidentRuleName(policyName, recording);
    getEveryNewAlertRuleName(policyName, recording);
  }

  getEveryNewIncidentRuleDescription(recording);
  getEveryNewAlertRuleDescription(recording);

  return asked;
};

/*
 * Every sentence a playbook step's approval names its action by (#10341):
 * each action's title, as the step editor words it.
 */
const sentencesThePlaybookActionTitlesLookUp: () => Set<string> =
  (): Set<string> => {
    const asked: Set<string> = new Set<string>();
    const recording: Translator = recordingTranslator(asked);

    for (const action of SECURITY_PLAYBOOK_ACTIONS) {
      getSecurityPlaybookApprovalActionTitle({
        translator: recording,
        action: action.type,
      });
    }

    return asked;
  };

/*
 * Every sentence a picker marks records that share a name with (#10314):
 * the pill of each kind, and the day it was made, which tells twins apart
 * when their descriptions do not. A chat's picker words them in the
 * language on its reader's account, as the Dashboard's do.
 */
const sentencesTheSharedNameMarksLookUp: () => Set<string> =
  (): Set<string> => {
    const asked: Set<string> = new Set<string>();
    const kinds: Array<SharedNameKind> = Object.values(
      SharedNameKind,
    ) as Array<SharedNameKind>;
    // Two of each kind named alike, made on different days, neither described.
    const options: Array<SharedNameOption> = kinds.flatMap(
      (kind: SharedNameKind, index: number): Array<SharedNameOption> => {
        return [1, 2].map((day: number): SharedNameOption => {
          return {
            value: `${kind}-${day}`,
            label: "Production",
            sharedName: {
              kind: kind,
              createdAt: new Date(Date.UTC(2026, 10, day + index * 2)),
            },
          };
        });
      },
    );

    getSharedNameMarksFor(options, {
      translator: recordingTranslator(asked),
      dates: {
        writeDay: (date: Date): string => {
          return date.toISOString().slice(0, 10);
        },
        writeMoment: (date: Date): string => {
          return date.toISOString();
        },
      },
    });

    return asked;
  };

/*
 * Every sentence a scheduled cloud cost report is written with (#11009):
 * what its email, chat message and text say (writeCloudCostReport) for a
 * report of every period and basis - rising and falling, the same, and
 * nothing at all; one account's and every account's; with a budget and
 * several, savings, commitments or none, a view's groups, unusual days -
 * and the lines its sender puts around them (CloudCostReportSender): the
 * CSV it attaches, a cost group's own section, and why each reader gets
 * it. CloudCostReport.ts and CloudCostBasis.ts are shared whole, so the
 * names the Reports page gives a report's scope and period and the readers
 * a send leaves out, and what Costs says each basis is, are among them.
 */
const sentencesTheCloudCostReportLooksUp: () => Set<string> =
  (): Set<string> => {
    const asked: Set<string> = new Set<string>();
    const recording: Translator = recordingTranslator(asked);

    const line: (
      name: string,
      amount: number,
      previousAmount: number,
    ) => CloudCostReportLine = (
      name: string,
      amount: number,
      previousAmount: number,
    ): CloudCostReportLine => {
      return { key: name, name, amount, previousAmount };
    };

    const section: (
      overrides: Partial<CloudCostReportSection>,
    ) => CloudCostReportSection = (
      overrides: Partial<CloudCostReportSection>,
    ): CloudCostReportSection => {
      return {
        kind: "summary",
        name: "",
        total: 1200,
        previousTotal: 1000,
        rises: [line("Amazon EC2", 700, 500)],
        falls: [line("Amazon S3", 50, 80)],
        groups: [line("Platform", 600, 500)],
        unallocated: { amount: 100, previousAmount: 90 },
        budgets: ["Production", "Staging"].map(
          (name: string): CloudCostReportBudgetLine => {
            return {
              name,
              amount: 5000,
              spent: 2500,
              month: "2026-11",
              basis: CloudCostBasis.Amortized,
            };
          },
        ),
        unusualDays: ["Amazon EC2", ""].map(
          (service: string): CloudCostReportUnusualDay => {
            return {
              day: "2026-11-18",
              accountName: "Production AWS",
              service,
              amount: 300,
              usual: 100,
            };
          },
        ),
        savings: {
          count: 3,
          monthlySavings: 420,
          top: [
            {
              action: "Stop the idle instance",
              resourceName: "batch-1",
              accountName: "Production AWS",
              monthlySavings: 69,
            },
          ],
        },
        commitments: {
          coveredPercent: 64,
          usedPercent: 97,
          hasCommitments: true,
        },
        ...overrides,
      };
    };

    const sections: Array<CloudCostReportSection> = [
      section({}),
      section({
        name: "Production AWS",
        total: 800,
        savings: { count: 1, monthlySavings: 20, top: [] },
        commitments: {
          coveredPercent: null,
          usedPercent: null,
          hasCommitments: false,
        },
      }),
      section({ total: 1000 }),
      section({ total: 0, previousTotal: 0 }),
    ];

    for (const period of Object.values(
      CloudCostReportPeriod,
    ) as Array<CloudCostReportPeriod>) {
      for (const basis of CLOUD_COST_BASES) {
        for (const reportSection of sections) {
          const content: CloudCostReportContent = {
            reportId: "r-1",
            reportName: "Weekly cloud costs",
            projectName: "Acme",
            scope: CloudCostReportScope.AllAccounts,
            period: period,
            start: "2026-11-16",
            lastDay: "2026-11-22",
            previousStart: "2026-11-09",
            previousLastDay: "2026-11-15",
            currency: "USD",
            basis: basis,
            section: reportSection,
            otherCurrencies: [{ name: "Azure EU", currency: "EUR" }],
            // Accounts counted in US dollars, as their cloud converted them (#12585).
            convertedCurrencies: [{ name: "Azure Japan", currency: "JPY" }],
            costsUrl: "https://oneuptime.example/dashboard/p/cloud/costs",
            csv: "",
            csvFileName: "cloud-costs.csv",
            readAt: "2026-11-23T08:00:00.000Z",
          };

          writeCloudCostReport({ content, translator: recording });
        }
      }
    }

    for (const sentence of [
      REPORT_CSV_ATTACHED,
      REPORT_GROUP_SECTION,
      REPORT_WHY_MEMBER,
      REPORT_WHY_GROUP,
      REPORT_WHY_ADDRESS,
      ...Object.values(CLOUD_COST_REPORT_SCOPE_LABELS),
      ...Object.values(CLOUD_COST_REPORT_PERIOD_LABELS),
      ...Object.values(CLOUD_COST_REPORT_SKIP_REASON_LABELS),
      ...Object.values(CLOUD_COST_BASIS_DESCRIPTIONS),
    ]) {
      recording.translateText(sentence);
    }

    return asked;
  };

/*
 * Every sentence what escalating a page did, or would do, is said with
 * (#11066): the Escalate dialog's words, which a page's call in its
 * person's language says too once 2 is pressed - each outcome, previewed
 * and done, of a named level, an unnamed one and none, with nobody, one,
 * two and three people named, on a policy and on a direct page; and why a
 * page could not be escalated. One that words each sentence, so a level's
 * label and a list of names - values worded in the sentence's language -
 * are looked up too.
 */
const sentencesThePassOnWordsLookUp: () => Set<string> = (): Set<string> => {
  const asked: Set<string> = new Set<string>();
  const recording: Translator = createTranslator(
    (text: string): string | undefined => {
      asked.add(text);
      return `«${text}»`;
    },
    "de",
  );
  const levels: Array<OnCallPassOnRule | undefined> = [
    { order: 2, name: "Platform leads" },
    { order: 3 },
    undefined,
  ];
  const people: Array<Array<string>> = [
    [],
    ["Ana Lopez"],
    ["Ana Lopez", "Bob Smith"],
    ["Ana Lopez", "Bob Smith", "Carl Diaz"],
  ];

  for (const outcome of Object.values(
    OnCallPassOnOutcome,
  ) as Array<OnCallPassOnOutcome>) {
    for (const isPreview of [true, false]) {
      for (const isDirectPage of [true, false]) {
        for (const level of levels) {
          for (const names of people) {
            describeOnCallPassOnResultInLanguage(
              {
                outcome,
                isPreview,
                isDirectPage,
                policyName: isDirectPage ? "" : "Payments on-call",
                rule: level,
                pagedNames: names,
                stillPagedNames: names,
                nextStepAt: new Date(Date.UTC(2026, 10, 27, 5, 28)),
                nextRule: level,
                ruleCount: 3,
              },
              recording,
              (at: Date): string => {
                return at.toISOString();
              },
            );
          }
        }
      }
    }
  }

  for (const refusal of Object.values(
    OnCallPassOnRefusal,
  ) as Array<OnCallPassOnRefusal>) {
    for (const acknowledgedByName of ["Ana Lopez", undefined]) {
      describeOnCallPassOnRefusalInLanguage(
        { passedOn: false, refusal, acknowledgedByName },
        recording,
      );
    }
  }

  return asked;
};

describe("the sentences the server and the Dashboard both write", () => {
  test("come from files the server's scan reads, a new monitor's criteria and a new status page's name among them", () => {
    expect(DASHBOARD_SHARED_TEXT_SOURCES).toContain(
      "packages/Common/Types/Monitor/MonitorCriteriaInstance.ts",
    );
    expect(DASHBOARD_SHARED_TEXT_SOURCES).toContain(
      "packages/Common/Utils/GuidedSetup/StatusPageRecords.ts",
    );
    // The first on-call policy and its two rules (#7995).
    expect(DASHBOARD_SHARED_TEXT_SOURCES).toContain(
      "packages/Common/Utils/GuidedSetup/OnCallPolicyRecords.ts",
    );
    expect(DASHBOARD_SHARED_TEXT_SOURCES).toContain(
      "packages/Common/Types/OnCallDutyPolicy/EveryNewEventRules.ts",
    );
    // Each playbook action's title, which a step's approval names (#10341).
    expect(DASHBOARD_SHARED_TEXT_SOURCES).toContain(
      "packages/Common/Types/SecurityPlaybook/SecurityPlaybookActionWords.ts",
    );
    // What a chat's picker says of records that share a name (#10314).
    expect(DASHBOARD_SHARED_TEXT_SOURCES).toContain(
      "packages/Common/Types/Database/SharedNameMarks.ts",
    );
    // A scheduled cloud cost report's words (#11009).
    expect(DASHBOARD_SHARED_TEXT_SOURCES).toContain(
      "packages/Common/Types/Cloud/CloudCostReportWords.ts",
    );
    // What escalating a page did, as the Escalate dialog and a call say it (#11066).
    expect(DASHBOARD_SHARED_TEXT_SOURCES).toContain(
      "packages/Common/Types/OnCallDutyPolicy/OnCallPassOnWords.ts",
    );

    const scanned: Array<string> = listSourceFiles();

    for (const source of DASHBOARD_SHARED_TEXT_SOURCES) {
      expect(SERVER_TEXT_SOURCES).toContain(source);
      expect(fs.existsSync(path.join(REPOSITORY_ROOT, source))).toBe(true);
      expect(scanned).toContain(path.join(REPOSITORY_ROOT, source));
    }

    expect(fs.existsSync(DASHBOARD_LOCALES_DIRECTORY)).toBe(true);
  });

  test("are every sentence a new monitor's default criteria, for every monitor type, a new status page's name, the first on-call policy with its rules, a playbook action's title, a picker's marks on records that share a name, a cloud cost report and what escalating a page did are written with, and nothing else", () => {
    const asked: Set<string> = new Set<string>([
      ...sentencesTheCriteriaLookUp(),
      ...sentencesTheStatusPageNameLooksUp(),
      ...sentencesTheFirstPolicyLooksUp(),
      ...sentencesThePlaybookActionTitlesLookUp(),
      ...sentencesTheSharedNameMarksLookUp(),
      ...sentencesTheCloudCostReportLooksUp(),
      ...sentencesThePassOnWordsLookUp(),
    ]);

    // Each kind's pill, and the day a twin was made (#10314).
    expect(sentencesTheSharedNameMarksLookUp()).toEqual(
      new Set<string>([
        "Same name as another team",
        "Same name as another label",
        "Same name as another policy",
        "Same name as another schedule",
        "Created {{date}}",
      ]),
    );

    // Every playbook action's title, as the step editor words it (#10341).
    expect(sentencesThePlaybookActionTitlesLookUp()).toEqual(
      new Set<string>(
        SECURITY_PLAYBOOK_ACTIONS.map(
          (action: (typeof SECURITY_PLAYBOOK_ACTIONS)[number]): string => {
            return action.title;
          },
        ),
      ),
    );

    // The name Ask AI and the status page guided setup start a page with.
    expect(sentencesTheStatusPageNameLooksUp()).toEqual(
      new Set<string>(["{{project}} Status"]),
    );

    // The first on-call policy, its two rules and what an unnamed one is called (#7995).
    expect(sentencesTheFirstPolicyLooksUp()).toEqual(
      new Set<string>([
        "Default on-call policy",
        "Page {{policy}} for every incident",
        "Page {{policy}} for every alert",
        "the new on-call policy",
        "Pages this on-call policy for every new incident. Added when the policy was created.",
        "Pages this on-call policy for every new alert. Added when the policy was created.",
      ]),
    );

    // The criteria of the website and API monitors Ask AI sets up are among them.
    expect(asked).toContain("Check if {{monitorName}} is online");
    expect(asked).toContain("{{monitorName}} is offline");
    // In single quotes in the source: Prettier's, for a sentence with double quotes.
    expect(asked).toContain(
      'This criteria checks if the request body of {{monitorName}} does not contain "{{keyword}}"',
    );

    expect(
      Array.from(asked)
        .filter((sentence: string): boolean => {
          return !sharedKeys.has(sentence);
        })
        .sort(),
    ).toEqual([]);

    expect(
      Array.from(sharedKeys)
        .filter((key: string): boolean => {
          return !asked.has(key);
        })
        .sort(),
    ).toEqual([]);
  });

  test("are in en.json as their own English, a plural's one form as its source writes it", () => {
    expect(sharedKeys.size).toBeGreaterThan(80);

    // "{{names}} are still being paged._one": "{{names}} is still being paged."
    const oneForms: Map<string, string> = new Map<string, string>();

    for (const key of keys) {
      if (key.one !== undefined) {
        oneForms.set(`${key.key}${PLURAL_ONE_SUFFIX}`, key.one);
      }
    }

    for (const key of sharedKeys) {
      expect([key, english[key]]).toEqual([key, oneForms.get(key) ?? key]);
    }
  });

  /*
   * Red after a Dashboard change to one of these sentences (a new wording,
   * a translation): run npm run i18n:server-sync from the repository's
   * root, which copies the Dashboard's wording here. Never word the
   * server's copy by hand.
   */
  test.each(TRANSLATED_LANGUAGES)(
    "%s words each of them exactly as the Dashboard's file of that language does (npm run i18n:server-sync copies it)",
    (language: string) => {
      const locale: LocaleDictionary = readLocale(language);
      const dashboard: LocaleDictionary = readDashboardLocale(language);
      let wordedApart: number = 0;

      for (const key of sharedKeys) {
        // The Dashboard words every one of them: none is left in English.
        expect([key, typeof dashboard[key]]).toEqual([key, "string"]);
        expect([key, locale[key]]).toEqual([key, dashboard[key]]);

        if (locale[key] !== english[key]) {
          wordedApart++;
        }
      }

      // Worded in the language, not copied from the English.
      expect(wordedApart).toBeGreaterThan(sharedKeys.size / 2);
    },
  );

  test.each(TRANSLATED_LANGUAGES)(
    "%s is what npm run i18n:server-sync writes: running it changes nothing",
    (language: string) => {
      const expected: LocaleDictionary = alignLocale({
        english: buildEnglishLocale(keys),
        locale: withDashboardWordings({
          english: buildEnglishLocale(keys),
          locale: readLocale(language),
          dashboard: readDashboardLocale(language),
          sharedKeys: sharedKeys,
        }),
      });

      expect(fs.readFileSync(getLocalePath(language), "utf8")).toBe(
        toLocaleText(expected),
      );
    },
  );
});

describe("getDashboardSharedKeys", () => {
  const shared: string = DASHBOARD_SHARED_TEXT_SOURCES[0]!;

  test("keeps the sentences of the shared files, a plural's one form with its key", () => {
    expect(
      Array.from(
        getDashboardSharedKeys([
          { key: "Check if {{monitorName}} is online", file: shared },
          { key: "{{count}} checks", one: "{{count}} check", file: shared },
          { key: "[Incident] {{title}}", file: "packages/Other.ts" },
          { key: "", file: shared },
        ]),
      ).sort(),
    ).toEqual(
      [
        "Check if {{monitorName}} is online",
        "{{count}} checks",
        `{{count}} checks${PLURAL_ONE_SUFFIX}`,
      ].sort(),
    );
  });

  test("a sentence a shared file and another file both look up is shared", () => {
    expect(
      getDashboardSharedKeys([
        { key: "Both", file: "packages/Other.ts" },
        { key: "Both", file: shared },
      ]).has("Both"),
    ).toBe(true);
  });
});

describe("withDashboardWordings", () => {
  const englishWords: LocaleDictionary = {
    "Check if {{monitorName}} is online": "Check if {{monitorName}} is online",
    "[Incident] {{title}}": "[Incident] {{title}}",
    New: "New",
  };

  test("the Dashboard's wording replaces one of the server's own, and the server's other sentences keep theirs", () => {
    expect(
      withDashboardWordings({
        english: englishWords,
        locale: {
          "Check if {{monitorName}} is online": "Hand-made {{monitorName}}",
          "[Incident] {{title}}": "[Vorfall] {{title}}",
        },
        dashboard: {
          "Check if {{monitorName}} is online":
            "Prüfen, ob {{monitorName}} online ist",
          "[Incident] {{title}}": "Not the server's",
        },
        sharedKeys: new Set<string>(["Check if {{monitorName}} is online"]),
      }),
    ).toEqual({
      "Check if {{monitorName}} is online":
        "Prüfen, ob {{monitorName}} online ist",
      "[Incident] {{title}}": "[Vorfall] {{title}}",
    });
  });

  test("a sentence the Dashboard has not worded yet is the English, never an older wording", () => {
    expect(
      withDashboardWordings({
        english: englishWords,
        locale: { New: "Neu (alt)" },
        dashboard: { New: "" },
        sharedKeys: new Set<string>(["New"]),
      }),
    ).toEqual({ New: "New" });
  });

  test("reads only the Dashboard's own wordings, never one it inherits", () => {
    const dashboard: LocaleDictionary = Object.create({
      New: "Inherited",
    }) as LocaleDictionary;

    expect(
      withDashboardWordings({
        english: englishWords,
        locale: {},
        dashboard: dashboard,
        sharedKeys: new Set<string>(["New"]),
      }),
    ).toEqual({ New: "New" });
  });

  test("leaves the file it is given as it was", () => {
    const locale: LocaleDictionary = { New: "Neu" };

    withDashboardWordings({
      english: englishWords,
      locale: locale,
      dashboard: { New: "Neu!" },
      sharedKeys: new Set<string>(["New"]),
    });

    expect(locale).toEqual({ New: "Neu" });
  });
});
