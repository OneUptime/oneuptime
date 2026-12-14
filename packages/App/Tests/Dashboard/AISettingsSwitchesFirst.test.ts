import {
  AI_INSIGHTS_SWITCHES,
  AI_LANE_ADVANCED_CARDS,
  AI_LANE_ADVANCED_COLUMNS,
  AI_LANE_PAGE_COPY,
  AI_LANE_RULES_COPY,
  AI_LANE_SWITCHES,
  AI_LANE_SWITCHES_TEST_ID,
  AI_LANE_ADVANCED_SECTION_TEST_ID,
  AI_INSIGHTS_SWITCHES_TEST_ID,
  AiInsightsSettingsCopy,
  AiLane,
  AiLaneAdvancedCard,
  AiLaneAdvancedState,
  EMPTY_AI_LANE_ADVANCED_STATE,
  ENABLE_AI_COLUMN,
  ENABLE_AI_NOTICE_SWITCH_TEST_ID,
  ENABLE_AI_SWITCH_TEST_ID,
  EnableAiCopy,
  getAiLaneAdvancedCardColumns,
  getAiLaneAdvancedSummary,
  getProjectAiNotices,
  getProjectAiProviderState,
  getProjectAiState,
  getProjectAiSwitchTestId,
  isAiLaneAdvancedConfigured,
  isAiLaneAdvancedValueSet,
  PROJECT_AI_NOTICE_CONTEXT_COPY,
  PROJECT_AI_OFF_NOTICE_TEST_ID,
  PROJECT_AI_OFF_SENTENCE_TEST_ID,
  PROJECT_AI_PROVIDER_NOTICE_TEST_ID,
  ProjectAiNoticeContext,
  ProjectAiNoticeCopy,
  ProjectAiNoticeKind,
  ProjectAiProviderState,
  ProjectAiState,
  ProjectAiSwitchDefinition,
  isAiLaneRulesCard,
  recordAiLaneAdvancedCard,
  recordAiLaneAdvancedRules,
  SECURITY_AI_SWITCHES,
  SecurityAiSettingsCopy,
  DATA_SECURITY_AI_SWITCHES,
  DataSecurityAiSettingsCopy,
} from "../../FeatureSet/Dashboard/src/Components/AISettings/ProjectAiSettingsCopy";
import {
  TELEMETRY_AI_SWITCHES,
  TELEMETRY_AI_SWITCHES_CARD_TITLE,
} from "../../FeatureSet/Dashboard/src/Components/TelemetryAi/TelemetryAiCopy";
import Project from "Common/Models/DatabaseModels/Project";
import {
  TELEMETRY_AI_LANE_LIST,
  TelemetryAiLane,
} from "Common/Types/AI/TelemetryAi";
import { getSwitchesInDrawnOrder } from "Common/UI/Components/ModelSwitch/ModelSwitchOrder";
import { TableColumnMetadata } from "Common/Types/Database/TableColumn";
import TableColumnType from "Common/Types/Database/TableColumnType";
import Permission from "Common/Types/Permission";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { DASHBOARD_LANGUAGES } from "Common/Tests/Helpers/TranslatedLanguages";

/*
 * AI settings pages show each AI behaviour as a switch that saves.
 *
 * The incident and alert AI settings pages (Incidents → AI → Settings and
 * Alerts → AI → Settings, under Settings → AI then) each showed nine
 * read-only rows behind an Update button that opened a three-step wizard
 * (Investigation / Limits / Fix Tasks), every field with a paragraph of
 * help; the postmortem draft was one more switch behind one more dialog;
 * AI → Insights → Settings was three switches behind Update, under
 * "deterministic statistical sensors file quiet insights"; and Enable AI
 * itself sat behind "Edit AI Features". Both investigation cards said
 * "Requires an LLM provider to be configured in Project Settings > AI >
 * LLM Providers" to everyone - untrue on OneUptime Cloud, where the global
 * providers are used - and nothing said when Enable AI was off, so every
 * switch read on while nothing ran.
 *
 * Now each AI behaviour is a switch that saves the moment it is flipped,
 * named for what it does (Components/AISettings/ProjectAiSettingsCopy);
 * what narrows or caps the work is folded under Advanced, whose folded
 * line says what the defaults do; and the pages say two things only when
 * they are true: AI is off (with its switch), or there is no LLM provider
 * AI can use.
 *
 * App cannot render React, so this pins the React-free copy and decisions,
 * and the pages' wiring as source. The pages themselves are rendered in
 * Common/Tests/App/Dashboard (ProjectAiSettingsSwitchPages,
 * ProjectAISettingsPages, AIInvestigationSettingsLimits), the shared card
 * in Common/Tests/UI/Components/ModelSwitchesCard, and every card that is
 * only switches is held by Common/Tests/UI/Components/Forms/SwitchCardsGuard.
 */

const DASHBOARD_SRC: string = path.join(
  __dirname,
  "..",
  "..",
  "FeatureSet",
  "Dashboard",
  "src",
);

const COMMON_ROOT: string = path.join(__dirname, "..", "..", "..", "Common");

const LOCALES_DIR: string = path.join(DASHBOARD_SRC, "Locales");

const OTHER_LOCALES: Array<string> = [...DASHBOARD_LANGUAGES];

const INCIDENT_PAGE: string = "Pages/Incidents/Settings/IncidentAISettings.tsx";
const ALERT_PAGE: string = "Pages/Alerts/Settings/AlertAISettings.tsx";
const INSIGHTS_PAGE: string = "Pages/AIInsights/Settings.tsx";
const SECURITY_PAGE: string = "Pages/SecurityEvents/AISettings.tsx";
const DATA_SECURITY_PAGE: string = "Pages/DataSecurity/AI.tsx";
const AI_FEATURES_PAGE: string = "Pages/Settings/AIFeatures.tsx";
const NOTICE: string = "Components/AISettings/ProjectAiNotice.tsx";
const SWITCHES_CARD: string = "Components/AISettings/ProjectAiSwitchesCard.tsx";
const CONFIRMATION: string = "Components/AISettings/EnableAiConfirmation.ts";
const READINESS: string = "Components/AISettings/useProjectAiReadiness.ts";

// Source with comments dropped and whitespace collapsed.
function readSource(file: string): string {
  return fs
    .readFileSync(file, "utf8")
    .replace(/\/\*[\s\S]*?\*\//g, "")
    .replace(/(^|[^:])\/\/.*$/gm, "$1")
    .replace(/\{\s*\}/g, "{}")
    .replace(/\s+/g, " ");
}

function readDashboard(relative: string): string {
  return readSource(path.join(DASHBOARD_SRC, relative));
}

function readLocale(locale: string): Record<string, unknown> {
  return JSON.parse(
    fs.readFileSync(path.join(LOCALES_DIR, `${locale}.json`), "utf8"),
  ) as Record<string, unknown>;
}

const SOURCE_FILE: RegExp = /\.tsx?$/;

function listSources(directory: string): Array<string> {
  const found: Array<string> = [];

  for (const entry of fs.readdirSync(directory, { withFileTypes: true })) {
    const full: string = path.join(directory, entry.name);

    if (entry.isDirectory()) {
      if (entry.name !== "Locales") {
        found.push(...listSources(full));
      }
    } else if (SOURCE_FILE.test(entry.name)) {
      found.push(full);
    }
  }

  return found;
}

// Words a switch that reads on = it happens never needs.
const ENABLE_OR_DISABLE: RegExp = /\b(enable|disable)/i;

const PULL_REQUEST: RegExp = /pull request/;

// The fix pull request switches' columns, before the rules held them.
const PULL_REQUEST_SWITCH_COLUMN: RegExp =
  /(CodeFixes|InstrumentationFixTasks)$/;

/*
 * The switches a new project starts without: fixing new incidents and
 * alerts changes infrastructure, and automatic pull requests change code,
 * so a project turns each on itself.
 */
const OFF_FOR_NEW_PROJECTS: Array<string> = [
  "enableAutomaticIncidentRemediation",
  "enableAutomaticAlertRemediation",
  "enableInsightFixTasks",
  "enableAutomaticProfileRemediation",
  "enableAutomaticTraceRemediation",
  "enableAutomaticExceptionRemediation",
  "enableAutomaticLogRemediation",
  "enableAutomaticMetricRemediation",
];

/*
 * Read-only telemetry insights switches whose Project column defaults to
 * true so every project — existing and new — sees Insights right away
 * without opting into code changes.
 */
const DEFAULT_ON_COLUMN_SWITCHES: Array<string> = [
  "enableProfileInsights",
  "enableTraceInsights",
  "enableExceptionInsights",
  "enableLogInsights",
  "enableMetricInsights",
];

/*
 * The cards under More settings that hold Project columns, not rules: the
 * same three on both pages.
 */
const COLUMN_CARDS: Array<AiLaneAdvancedCard> = AI_LANE_ADVANCED_CARDS[
  AiLane.Incident
].filter((card: AiLaneAdvancedCard): boolean => {
  return !isAiLaneRulesCard(card);
});

/*
 * Every switch on the pages, the ones under a switch too: Incidents, Alerts,
 * AI Insights, Security Events → AI → Settings (triaging new cases) and
 * Data Security → AI (working on new issues).
 */
const ALL_SWITCHES: Array<ProjectAiSwitchDefinition<string>> = [
  ...getSwitchesInDrawnOrder(AI_LANE_SWITCHES[AiLane.Incident]),
  ...getSwitchesInDrawnOrder(AI_LANE_SWITCHES[AiLane.Alert]),
  ...AI_INSIGHTS_SWITCHES,
  ...SECURITY_AI_SWITCHES,
  ...DATA_SECURITY_AI_SWITCHES,
  // Each telemetry product's AI → Settings: the Profiler's, finding slow code.
  ...TELEMETRY_AI_LANE_LIST.flatMap(
    (lane: TelemetryAiLane): Array<ProjectAiSwitchDefinition<string>> => {
      return TELEMETRY_AI_SWITCHES[lane];
    },
  ),
];

function columnsOf(
  switches: Array<ProjectAiSwitchDefinition<string>>,
): Array<string> {
  return switches.map(
    (definition: ProjectAiSwitchDefinition<string>): string => {
      return definition.column;
    },
  );
}

const PG_SCHEMA_FILE: string = path.join(
  COMMON_ROOT,
  "..",
  "..",
  "rust",
  "crates",
  "ou-db-pg",
  "baseline",
  "schema.sql",
);

/*
 * The per-feature AI switches a new project starts with, held against the
 * Postgres Project table schema.
 */
const NEW_PROJECT_AI_DEFAULT_COLUMNS: ReadonlyArray<string> = [
  "enableAutomaticIncidentInvestigation",
  "enableAutomaticAlertInvestigation",
  "enableAutomaticSecurityCaseTriage",
  "enableAutomaticSecurityCaseResponse",
  "enableAutomaticDataSecurityAi",
  "enableAutomaticPostmortemDraft",
  "enableAiInsights",
  "autoArchiveNonActionableExceptions",
];

function newProjectAiDefaultColumns(): Array<string> {
  const schema: string = fs.readFileSync(PG_SCHEMA_FILE, "utf8");

  for (const column of NEW_PROJECT_AI_DEFAULT_COLUMNS) {
    expect(schema).toContain(`"${column}" boolean`);
  }

  return [...NEW_PROJECT_AI_DEFAULT_COLUMNS];
}

describe("every AI behaviour is a switch", () => {
  test("each per-feature AI switch a new project starts with has exactly one switch on a page", () => {
    const fromServer: Array<string> = newProjectAiDefaultColumns();
    const onPages: Array<string> = Array.from(new Set(columnsOf(ALL_SWITCHES)));

    // A walk that found nothing would pass vacuously.
    expect(fromServer.length).toBeGreaterThanOrEqual(6);
    expect(
      onPages
        .filter((column: string): boolean => {
          return (
            !OFF_FOR_NEW_PROJECTS.includes(column) &&
            !DEFAULT_ON_COLUMN_SWITCHES.includes(column)
          );
        })
        .sort(),
    ).toEqual([...fromServer].sort());
  });

  test("fixing new incidents and alerts has a switch on each page, and starts off even for a new project", () => {
    expect(columnsOf(AI_LANE_SWITCHES[AiLane.Incident])).toContain(
      "enableAutomaticIncidentRemediation",
    );
    expect(columnsOf(AI_LANE_SWITCHES[AiLane.Alert])).toContain(
      "enableAutomaticAlertRemediation",
    );
    expect(columnsOf(AI_LANE_SWITCHES[AiLane.Incident])).not.toContain(
      "enableAutomaticAlertRemediation",
    );
    expect(columnsOf(AI_LANE_SWITCHES[AiLane.Alert])).not.toContain(
      "enableAutomaticIncidentRemediation",
    );

    for (const column of OFF_FOR_NEW_PROJECTS) {
      expect(newProjectAiDefaultColumns()).not.toContain(column);
    }

    // Right under the investigation switch: investigate, then fix.
    expect(columnsOf(AI_LANE_SWITCHES[AiLane.Incident]).slice(0, 2)).toEqual([
      "enableAutomaticIncidentInvestigation",
      "enableAutomaticIncidentRemediation",
    ]);
    expect(columnsOf(AI_LANE_SWITCHES[AiLane.Alert]).slice(0, 2)).toEqual([
      "enableAutomaticAlertInvestigation",
      "enableAutomaticAlertRemediation",
    ]);

    for (const lane of [AiLane.Incident, AiLane.Alert]) {
      const fix: ProjectAiSwitchDefinition<string> = AI_LANE_SWITCHES[lane][1]!;

      /*
       * What fixes: the AI agent where it happens, one of the runbooks or
       * of the project's external MCP servers, or a pull request - one of
       * the ways it fixes, not a switch of its own.
       */
      expect(fix.description).toContain("through the AI agent");
      expect(fix.description).toContain(
        "with one of your runbooks or MCP servers, or with a pull request.",
      );
      expect(fix.children).toBeUndefined();
      /*
       * Who decides whether a fix waits, in one sentence: that agent's
       * settings, or a rule (one that fixes without asking and names a
       * runbook, or runs its runbooks every time).
       */
      expect(fix.note).toBe(
        "Nothing runs without approval unless the AI agent's settings or a rule allow it.",
      );
    }
  });

  test("Enable AI is no per-feature switch: it is the project's only master switch, on its own page", () => {
    expect(ENABLE_AI_COLUMN).toBe("enableAi");
    expect(columnsOf(ALL_SWITCHES)).not.toContain(ENABLE_AI_COLUMN);
    expect(newProjectAiDefaultColumns()).not.toContain(ENABLE_AI_COLUMN);
  });

  test("every switch saves a boolean Project column with the right column default (read-only telemetry insights default on; all other feature switches default off)", () => {
    const project: Project = new Project();

    for (const column of columnsOf(ALL_SWITCHES)) {
      const metadata: TableColumnMetadata =
        project.getTableColumnMetadata(column);
      const expectedDefault: boolean =
        DEFAULT_ON_COLUMN_SWITCHES.includes(column);

      expect([column, metadata.type, metadata.defaultValue]).toEqual([
        column,
        TableColumnType.Boolean,
        expectedDefault,
      ]);
    }

    // The master switch defaults on.
    expect(project.getTableColumnMetadata(ENABLE_AI_COLUMN).defaultValue).toBe(
      true,
    );
  });

  /*
   * The behaviours take Project Owner or Project Admin; Enable AI takes
   * Project Owner or Manage Billing. Both are narrower than the Project
   * table's update list, which is why each switch locks on its own column.
   */
  test("who may change them is the columns' own update list", () => {
    const project: Project = new Project();

    for (const column of columnsOf(ALL_SWITCHES)) {
      expect([
        column,
        project.getColumnAccessControlFor(column)?.update,
      ]).toEqual([column, [Permission.ProjectOwner, Permission.ProjectAdmin]]);
    }

    expect(project.getColumnAccessControlFor(ENABLE_AI_COLUMN)?.update).toEqual(
      [Permission.ProjectOwner, Permission.ManageProjectBilling],
    );
    expect(project.getUpdatePermissions()).toEqual(
      expect.arrayContaining([
        Permission.ProjectAdmin,
        Permission.EditProject,
        Permission.ManageProjectBilling,
      ]),
    );
  });

  test("the switches read on = it happens, in plain words", () => {
    for (const definition of ALL_SWITCHES) {
      expect([
        definition.title,
        ENABLE_OR_DISABLE.test(definition.title),
      ]).toEqual([definition.title, false]);
    }

    expect(
      AI_LANE_SWITCHES[AiLane.Incident].map(
        (definition: ProjectAiSwitchDefinition<string>): string => {
          return definition.title;
        },
      ),
    ).toEqual([
      "Investigate new incidents",
      "Fix new incidents automatically",
      "Draft a postmortem when an incident resolves",
    ]);
    expect(
      AI_LANE_SWITCHES[AiLane.Alert].map(
        (definition: ProjectAiSwitchDefinition<string>): string => {
          return definition.title;
        },
      ),
    ).toEqual(["Investigate new alerts", "Fix new alerts automatically"]);

    // No switch under fixing: its pull requests are each rule's.
    for (const lane of [AiLane.Incident, AiLane.Alert]) {
      expect(AI_LANE_SWITCHES[lane][1]!.children || []).toEqual([]);
    }
    expect(
      AI_INSIGHTS_SWITCHES.map(
        (definition: ProjectAiSwitchDefinition<string>): string => {
          return definition.title;
        },
      ),
    ).toEqual([
      "Watch telemetry for problems",
      "Open a fix pull request when an insight points at your code",
      "Archive exceptions that are expected",
    ]);
  });

  test("no switch speaks in jargon, or says it is required to configure anything", () => {
    const sentences: Array<string> = [
      ...ALL_SWITCHES.flatMap(
        (definition: ProjectAiSwitchDefinition<string>): Array<string> => {
          return [
            definition.title,
            definition.description,
            definition.note || "",
          ];
        },
      ),
      AiInsightsSettingsCopy.cardDescription,
      AI_LANE_PAGE_COPY[AiLane.Incident].switchesCardDescription,
      AI_LANE_PAGE_COPY[AiLane.Alert].switchesCardDescription,
    ];

    for (const sentence of sentences) {
      for (const jargon of [
        /deterministic/i,
        /statistical sensors/i,
        /quiet insights/i,
        /proactive telemetry watch/i,
        /fix recipes/i,
        /Requires an LLM provider/i,
      ]) {
        expect([sentence, jargon.test(sentence)]).toEqual([sentence, false]);
      }
    }
  });

  test("every pull request switch says what it needs, and that nothing merges by itself", () => {
    const pullRequestSwitches: Array<ProjectAiSwitchDefinition<string>> =
      ALL_SWITCHES.filter(
        (definition: ProjectAiSwitchDefinition<string>): boolean => {
          return PULL_REQUEST.test(definition.title);
        },
      );

    expect(
      pullRequestSwitches.map(
        (definition: ProjectAiSwitchDefinition<string>): string => {
          return definition.column;
        },
      ),
    ).toEqual([
      "enableInsightFixTasks",
      "enableAutomaticProfileRemediation",
      "enableAutomaticTraceRemediation",
      "enableAutomaticExceptionRemediation",
      "enableAutomaticLogRemediation",
      "enableAutomaticMetricRemediation",
    ]);

    for (const definition of pullRequestSwitches) {
      /*
       * A repository connected in Code: on GitHub, GitLab, Forgejo, Gitea
       * or any Git server - not only through the GitHub App.
       */
      expect([definition.title, definition.note]).toEqual([
        definition.title,
        "Needs a repository connected in Code.",
      ]);
      expect(definition.description).toContain(
        "Nothing is merged automatically.",
      );
    }
  });

  /*
   * "Both of these toggles should be inside of Remediation Rule, inside of
   * More, and they should be checked by default ... You can remove these
   * toggles from the main card" - the maintainer. The incident and alert
   * pages draw no pull request switch; the rules table under More settings
   * says that, with no rule, fixing opens them.
   */
  test("fixing's pull requests are no switches of the incident and alert pages: the rules hold them", () => {
    for (const lane of [AiLane.Incident, AiLane.Alert]) {
      for (const definition of getSwitchesInDrawnOrder(
        AI_LANE_SWITCHES[lane],
      )) {
        expect([
          definition.column,
          PULL_REQUEST_SWITCH_COLUMN.test(definition.column),
        ]).toEqual([definition.column, false]);
        expect([definition.title, PULL_REQUEST.test(definition.title)]).toEqual(
          [definition.title, false],
        );
      }

      expect(AI_LANE_RULES_COPY[lane].aiRulesDescription).toContain(
        "while fixing is on, pull requests included.",
      );
    }

    // A project's switch columns are gone from the model, too.
    const project: Project = new Project();

    for (const retired of [
      "enableAutomaticIncidentCodeFixes",
      "enableIncidentInstrumentationFixTasks",
      "enableAutomaticAlertCodeFixes",
      "enableAlertInstrumentationFixTasks",
    ]) {
      expect([retired, project.hasColumn(retired)]).toEqual([retired, false]);
    }
  });

  test("each switch has its own test id, from its column", () => {
    const ids: Array<string> = columnsOf(ALL_SWITCHES).map(
      getProjectAiSwitchTestId,
    );

    expect(ids[0]).toBe("ai-switch-enableAutomaticIncidentInvestigation");
    // The two lanes' PR switches share titles, never ids.
    expect(new Set(ids).size).toBe(ids.length);
  });
});

describe("the pages draw switches first, and fold the limits", () => {
  test("Incidents → AI → Settings: notice, switches, then the limits under Advanced", () => {
    const page: string = readDashboard(INCIDENT_PAGE);

    expect(page).toContain(
      "<ProjectAiNotice context={ProjectAiNoticeContext.Incidents} />",
    );
    expect(page).toContain("switches={AI_LANE_SWITCHES[AiLane.Incident]}");
    expect(page).toContain(
      "dataTestId={AI_LANE_SWITCHES_TEST_ID[AiLane.Incident]}",
    );
    expect(page).toContain("<AdvancedPageSection");
    expect(page).toContain("summary={advanced.summary}");
    // Its cards, by name, the ones holding a limit as chips.
    expect(page).toContain("items={advanced.items}");
    expect(page.indexOf("<ProjectAiNotice")).toBeLessThan(
      page.indexOf("<ProjectAiSwitchesCard"),
    );
    expect(page.indexOf("<ProjectAiSwitchesCard")).toBeLessThan(
      page.indexOf("<AdvancedPageSection"),
    );
  });

  test("Alerts → AI → Settings is the same, for alerts", () => {
    const page: string = readDashboard(ALERT_PAGE);

    expect(page).toContain(
      "<ProjectAiNotice context={ProjectAiNoticeContext.Alerts} />",
    );
    expect(page).toContain("switches={AI_LANE_SWITCHES[AiLane.Alert]}");
    expect(page).toContain("<AdvancedPageSection");
    expect(page).toContain("summary={advanced.summary}");
  });

  test.each([[INCIDENT_PAGE], [ALERT_PAGE]])(
    "%s has no wizard, no Update button, and three one-page cards under Advanced, each with its own Edit",
    (file: string) => {
      const page: string = readDashboard(file);

      expect(page).not.toContain("formSteps");
      expect(page).not.toContain("stepId");
      expect(page).not.toContain('editButtonText={"Update"}');
      expect(page).not.toContain("FormFieldSchemaType.Toggle");
      expect(page.split("<CardModelDetail<Project>").length - 1).toBe(
        COLUMN_CARDS.length,
      );
      expect(COLUMN_CARDS).toHaveLength(3);
      expect(page.split('editButtonText="Edit"').length - 1).toBe(3);
      // Every card names its dialog for what it edits, not "Edit Project".
      expect(page.split("editModalTitle=").length - 1).toBe(3);
      // Each card's Edit is gated on its own two columns.
      expect(page).toContain(
        "getProjectColumnsEditGate({ fields: getAiLaneAdvancedCardColumns(",
      );
    },
  );

  test.each([
    [INCIDENT_PAGE, "AiLane.Incident"],
    [ALERT_PAGE, "AiLane.Alert"],
  ])(
    "%s folds the one table of AI rules under More settings, first, reporting what it holds",
    (file: string, lane: string) => {
      const page: string = readDashboard(file);
      const advanced: string = page.slice(page.indexOf("<AdvancedPageSection"));

      /*
       * The table reports what it holds to the section, and has the fix
       * switch read again what the rules fix (AiRulesFixNothing): a rule
       * added, changed or turned off can make every rule say Don't fix.
       */
      expect(page).toContain(
        "const onAiRulesLoaded: (count: number) => void = advanced.onRulesLoaded( AiLaneAdvancedCard.AiRules, );",
      );
      expect(advanced).toContain(
        `<AiRulesTable lane={${lane}} onRulesLoaded={(count: number): void => { onAiRulesLoaded(count); fixNothing.refresh(); }} />`,
      );
      // Nothing about rules shows above the fold.
      expect(page.indexOf("<AiRulesTable")).toBeGreaterThan(
        page.indexOf("<AdvancedPageSection"),
      );
      // First under it: which incidents OneUptime AI works on, and how.
      expect(advanced.indexOf("<AiRulesTable")).toBeLessThan(
        advanced.indexOf("<CardModelDetail"),
      );
      // Once, and the two tables it replaced are gone.
      expect(page.split("<AiRulesTable").length).toBe(2);
      expect(page).not.toContain("AIInvestigationRulesTable");
      expect(page).not.toContain("AutoRemediationRulesTable");
    },
  );

  test("Security Events → AI → Settings is the notice, its two switches - triaging new cases and working them - and what OneUptime AI may do on a case", () => {
    const page: string = readDashboard(SECURITY_PAGE);

    expect(page).toContain(
      "<ProjectAiNotice context={ProjectAiNoticeContext.SecurityEvents} />",
    );
    expect(page).toContain("switches={SECURITY_AI_SWITCHES}");
    expect(page).toContain("cardTitle={SecurityAiSettingsCopy.cardTitle}");
    expect(page).not.toContain("CardModelDetail");
    expect(
      SECURITY_AI_SWITCHES.map(
        (definition: ProjectAiSwitchDefinition<string>): string => {
          return definition.column;
        },
      ),
    ).toEqual([
      "enableAutomaticSecurityCaseTriage",
      // Working a case end to end (#10352), within the card under the switches.
      "enableAutomaticSecurityCaseResponse",
    ]);
    // The notice, then the switches, then what OneUptime AI may do on a case.
    expect(page.indexOf("<ProjectAiNotice")).toBeLessThan(
      page.indexOf("<ProjectAiSwitchesCard"),
    );
    expect(page.indexOf("<ProjectAiSwitchesCard")).toBeLessThan(
      page.indexOf("<SecurityCaseAiLimitsCard"),
    );
    /*
     * The card says what the Incidents' and Alerts' AI settings say: their
     * title, and that it works on its own and can be turned off. It used to
     * say a person runs every playbook, which a Triaged as Likely Malicious
     * playbook does not wait for.
     */
    expect(SecurityAiSettingsCopy.cardTitle).toBe(
      AI_LANE_PAGE_COPY[AiLane.Incident].switchesCardTitle,
    );
    expect(SecurityAiSettingsCopy.cardDescription).toBe(
      "It works on security cases on its own. Turn off anything you do not want it to do.",
    );
  });

  test("Data Security → AI starts with the notice and its one switch, working on new issues", () => {
    const page: string = readDashboard(DATA_SECURITY_PAGE);

    expect(page).toContain(
      "<ProjectAiNotice context={ProjectAiNoticeContext.DataSecurity} />",
    );
    expect(page).toContain("switches={DATA_SECURITY_AI_SWITCHES}");
    expect(page).toContain("cardTitle={DataSecurityAiSettingsCopy.cardTitle}");
    // The notice and the switch come before the lists of what AI proposed and did.
    expect(page.indexOf("<ProjectAiNotice")).toBeLessThan(
      page.indexOf("<ProjectAiSwitchesCard"),
    );
    expect(page.indexOf("<ProjectAiSwitchesCard")).toBeLessThan(
      page.indexOf("<ModelTable"),
    );
    expect(
      DATA_SECURITY_AI_SWITCHES.map(
        (definition: ProjectAiSwitchDefinition<string>): string => {
          return definition.column;
        },
      ),
    ).toEqual(["enableAutomaticDataSecurityAi"]);
    expect(DataSecurityAiSettingsCopy.cardTitle).toBe(
      AI_LANE_PAGE_COPY[AiLane.Incident].switchesCardTitle,
    );
    expect(DataSecurityAiSettingsCopy.cardDescription).toBe(
      "It works on Data Security issues on its own. Turn off anything you do not want it to do.",
    );
  });

  test("Profiler → AI → Settings is the notice, its one switch, and its AI rules folded under More settings", () => {
    const page: string = readDashboard(
      "Components/TelemetryAi/TelemetryAiSettingsPage.tsx",
    );

    expect(page).toContain("<ProjectAiNotice context={copy.noticeContext} />");
    expect(page).toContain("switches={TELEMETRY_AI_SWITCHES[props.lane]}");
    expect(page).toContain("cardTitle={TELEMETRY_AI_SWITCHES_CARD_TITLE}");
    expect(page).toContain("<AdvancedPageSection");
    expect(page).toContain("<TelemetryAiRulesTable");
    expect(page).not.toContain("CardModelDetail");
    expect(readDashboard("Pages/Profiles/AI/Settings.tsx")).toContain(
      "<TelemetryAiSettingsPage lane={TelemetryAiLane.Profile} />",
    );

    expect(
      TELEMETRY_AI_SWITCHES[TelemetryAiLane.Profile].map(
        (definition: ProjectAiSwitchDefinition<string>): string => {
          return definition.column;
        },
      ),
    ).toEqual(["enableProfileInsights", "enableAutomaticProfileRemediation"]);
    // The card's title is every AI settings page's.
    expect(TELEMETRY_AI_SWITCHES_CARD_TITLE).toBe(
      AI_LANE_PAGE_COPY[AiLane.Incident].switchesCardTitle,
    );
  });

  test("AI → Insights → Settings is the notice and its three switches", () => {
    const page: string = readDashboard(INSIGHTS_PAGE);

    expect(page).toContain(
      "<ProjectAiNotice context={ProjectAiNoticeContext.Insights} />",
    );
    expect(page).toContain("switches={AI_INSIGHTS_SWITCHES}");
    expect(page).not.toContain("CardModelDetail");
  });

  test("Project Settings → AI → AI Features is Enable AI's switch, asking before it turns AI off", () => {
    const page: string = readDashboard(AI_FEATURES_PAGE);
    const confirmation: string = readDashboard(CONFIRMATION);

    expect(page).toContain("<ModelSwitchCard<Project>");
    expect(page).toContain("column={ENABLE_AI_COLUMN}");
    expect(page).toContain("getConfirmation={getEnableAiConfirmation}");
    expect(page).toContain("dataTestId={ENABLE_AI_SWITCH_TEST_ID}");
    // The provider notice sits under the switch, so it never moves it.
    expect(page.indexOf("<ModelSwitchCard")).toBeLessThan(
      page.indexOf(
        "<ProjectAiNotice context={ProjectAiNoticeContext.AiFeatures} />",
      ),
    );
    /*
     * Switch first. Then the project's AI context (#5198), in sight: what
     * OneUptime AI should know about the team's systems, one quiet line
     * with none written. The page's other cards - the project's Daily
     * limits and its Limits per run (#6440) - are folded under More
     * settings, after both.
     */
    expect(page.indexOf("<ProjectAiContextCard />")).toBeGreaterThan(
      page.indexOf(
        "<ProjectAiNotice context={ProjectAiNoticeContext.AiFeatures} />",
      ),
    );
    expect(page.indexOf("<AdvancedPageSection")).toBeGreaterThan(
      page.indexOf("<ProjectAiContextCard />"),
    );
    expect(page.split("<ProjectAiContextCard").length - 1).toBe(1);
    expect(page.indexOf("<CardModelDetail")).toBeGreaterThan(
      page.indexOf("<AdvancedPageSection"),
    );
    expect(page.lastIndexOf("<CardModelDetail")).toBeLessThan(
      page.indexOf("</AdvancedPageSection>"),
    );
    expect(page.split("<CardModelDetail").length - 1).toBe(2);

    expect(confirmation).toContain("if (isTurningOn) { return undefined; }");
    expect(confirmation).toContain("submitButtonType: ButtonStyleType.DANGER");
  });

  /*
   * Two people approve a riskier fix (#6148's follow-up): a switch of its
   * own, folded under More settings after the daily limits - a rule on who
   * approves, not an AI feature, so it is none of the switches a new
   * project starts with on, and Enable AI stays the page's first switch.
   */
  test("More settings on AI Features holds Fix approvals: one switch that saves its own column, after the daily limits", () => {
    const page: string = readDashboard(AI_FEATURES_PAGE);
    const copy: string = readDashboard(
      "Components/AISettings/FixApprovalsCopy.ts",
    );

    expect(page.split("<ModelSwitchCard<Project>").length - 1).toBe(2);
    expect(page).toContain("column={TWO_APPROVALS_COLUMN}");
    expect(page).toContain("dataTestId={FIX_APPROVALS_SWITCH_TEST_ID}");
    expect(page).toContain("cardId={FIX_APPROVALS_CARD_KEY}");
    expect(page).toContain("getFixApprovalsFoldedItem(isTwoApprovalsOn)");
    // Inside the fold, after the daily limits; never before Enable AI.
    expect(page.indexOf("column={TWO_APPROVALS_COLUMN}")).toBeGreaterThan(
      page.indexOf("<CardModelDetail"),
    );
    expect(page.indexOf("column={TWO_APPROVALS_COLUMN}")).toBeLessThan(
      page.indexOf("</AdvancedPageSection>"),
    );
    expect(page.indexOf("column={ENABLE_AI_COLUMN}")).toBeLessThan(
      page.indexOf("column={TWO_APPROVALS_COLUMN}"),
    );
    // Nothing runs when it is flipped: it asks nothing first.
    expect(
      page.slice(page.indexOf("column={TWO_APPROVALS_COLUMN}")),
    ).not.toContain("getConfirmation");

    expect(copy).toContain(
      'TWO_APPROVALS_COLUMN: TwoApprovalsColumn = "requireTwoApprovalsForRiskierFixes"',
    );
    expect(newProjectAiDefaultColumns()).not.toContain(
      "requireTwoApprovalsForRiskierFixes",
    );
    expect(columnsOf(ALL_SWITCHES)).not.toContain(
      "requireTwoApprovalsForRiskierFixes",
    );

    // Off for every project, set by owners and admins only.
    const metadata: TableColumnMetadata = new Project().getTableColumnMetadata(
      "requireTwoApprovalsForRiskierFixes",
    );
    expect(metadata.type).toBe(TableColumnType.Boolean);
    expect(metadata.defaultValue).toBe(false);
    expect(
      new Project().getColumnAccessControlFor(
        "requireTwoApprovalsForRiskierFixes",
      )?.update,
    ).toEqual([Permission.ProjectOwner, Permission.ProjectAdmin]);
  });

  test("the notice holds Enable AI's own switch, with the same confirmation, for those who may change it", () => {
    const notice: string = readDashboard(NOTICE);

    expect(notice).toContain("<ModelSwitchRow<Project>");
    expect(notice).toContain("column={ENABLE_AI_COLUMN}");
    expect(notice).toContain("getConfirmation={getEnableAiConfirmation}");
    expect(notice).toContain(
      "PermissionGate.checkColumnUpdate( new Project(), ENABLE_AI_COLUMN, ).isAllowed",
    );
    expect(notice).toContain("EnableAiCopy.whoCanTurnOn");
    expect(notice).toContain("RouteMap[PageMap.SETTINGS_AI_LLM_PROVIDERS]");
  });

  test("the switches card saves each Project column on its own", () => {
    const card: string = readDashboard(SWITCHES_CARD);

    expect(card).toContain("<ModelSwitchesCard<Project>");
    expect(card).toContain("modelType={Project}");
    expect(card).toContain(
      "dataTestId: getProjectAiSwitchTestId(definition.column)",
    );
  });

  test("readiness asks the project and the providers the chat uses, and hears Enable AI saved anywhere", () => {
    const readiness: string = readDashboard(READINESS);

    expect(readiness).toContain(
      'PROJECT_AI_PROVIDERS_PATH: string = "/ai-chat/providers"',
    );
    expect(readiness).toContain("select: { enableAi: true, }");
    expect(readiness).toContain("subscribeToModelSwitchSaved({");
    expect(readiness).toContain("column: ENABLE_AI_COLUMN");
  });
});

describe("what the notices say, and when", () => {
  const contexts: Array<ProjectAiNoticeContext> = [
    ProjectAiNoticeContext.Incidents,
    ProjectAiNoticeContext.Alerts,
    ProjectAiNoticeContext.Insights,
  ];

  test("nothing while all is well, or while nothing is known", () => {
    for (const context of [...contexts, ProjectAiNoticeContext.AiFeatures]) {
      for (const aiState of [ProjectAiState.On, ProjectAiState.Unknown]) {
        for (const providerState of [
          ProjectAiProviderState.Usable,
          ProjectAiProviderState.Unknown,
        ]) {
          expect(
            getProjectAiNotices({
              context,
              aiState,
              providerState,
              isChangedHere: false,
            }),
          ).toEqual([]);
        }
      }
    }
  });

  test("AI off: only that, whatever the provider - it is the one thing to fix first", () => {
    for (const context of contexts) {
      for (const providerState of [
        ProjectAiProviderState.Usable,
        ProjectAiProviderState.Missing,
        ProjectAiProviderState.NoDefault,
        ProjectAiProviderState.Unknown,
      ]) {
        expect(
          getProjectAiNotices({
            context,
            aiState: ProjectAiState.Off,
            providerState,
            isChangedHere: false,
          }),
        ).toEqual([ProjectAiNoticeKind.AiOff]);
      }
    }
  });

  test("AI Features never says AI is off: its switch is the page", () => {
    expect(
      getProjectAiNotices({
        context: ProjectAiNoticeContext.AiFeatures,
        aiState: ProjectAiState.Off,
        providerState: ProjectAiProviderState.Missing,
        isChangedHere: false,
      }),
    ).toEqual([]);
    expect(
      getProjectAiNotices({
        context: ProjectAiNoticeContext.AiFeatures,
        aiState: ProjectAiState.On,
        providerState: ProjectAiProviderState.Missing,
        isChangedHere: false,
      }),
    ).toEqual([ProjectAiNoticeKind.ProviderMissing]);
  });

  test("AI on with no provider to use: which of the two it is", () => {
    for (const context of contexts) {
      expect(
        getProjectAiNotices({
          context,
          aiState: ProjectAiState.On,
          providerState: ProjectAiProviderState.Missing,
          isChangedHere: false,
        }),
      ).toEqual([ProjectAiNoticeKind.ProviderMissing]);
      expect(
        getProjectAiNotices({
          context,
          aiState: ProjectAiState.On,
          providerState: ProjectAiProviderState.NoDefault,
          isChangedHere: false,
        }),
      ).toEqual([ProjectAiNoticeKind.ProviderNoDefault]);
    }
  });

  test("turned on from the notice, it stays, with the provider's notice under it when one is missing", () => {
    expect(
      getProjectAiNotices({
        context: ProjectAiNoticeContext.Incidents,
        aiState: ProjectAiState.On,
        providerState: ProjectAiProviderState.Missing,
        isChangedHere: true,
      }),
    ).toEqual([ProjectAiNoticeKind.AiOff, ProjectAiNoticeKind.ProviderMissing]);
    expect(
      getProjectAiNotices({
        context: ProjectAiNoticeContext.Incidents,
        aiState: ProjectAiState.On,
        providerState: ProjectAiProviderState.Usable,
        isChangedHere: true,
      }),
    ).toEqual([ProjectAiNoticeKind.AiOff]);
  });

  test("the provider is read from what the chat's providers endpoint answers", () => {
    expect(
      getProjectAiProviderState({
        defaultProviderId: "9d9d9d9d-0000-4000-8000-000000000001",
        providers: [],
      }),
    ).toBe(ProjectAiProviderState.Usable);
    expect(
      getProjectAiProviderState({ defaultProviderId: null, providers: [] }),
    ).toBe(ProjectAiProviderState.Missing);
    expect(
      getProjectAiProviderState({
        defaultProviderId: null,
        providers: [{ id: "a" }],
      }),
    ).toBe(ProjectAiProviderState.NoDefault);
    // Anything it cannot read says nothing.
    for (const answer of [
      null,
      undefined,
      "error",
      [],
      {},
      { defaultProviderId: "" },
      { providers: "many" },
    ]) {
      expect(getProjectAiProviderState(answer)).toBe(
        ProjectAiProviderState.Unknown,
      );
    }
  });

  test("Enable AI is off only when it says false: the column is NOT NULL DEFAULT true", () => {
    expect(getProjectAiState({ enableAi: false })).toBe(ProjectAiState.Off);
    expect(getProjectAiState({ enableAi: true })).toBe(ProjectAiState.On);
    expect(getProjectAiState({})).toBe(ProjectAiState.On);
    expect(getProjectAiState(null)).toBe(ProjectAiState.Unknown);
  });

  test("each page says what AI being off, or a missing provider, stops there", () => {
    for (const context of [...contexts, ProjectAiNoticeContext.AiFeatures]) {
      const copy: { aiOffDescription: string; providerConsequence: string } =
        PROJECT_AI_NOTICE_CONTEXT_COPY[context];

      expect([context, copy.aiOffDescription]).toEqual([
        context,
        expect.stringMatching(/^OneUptime AI is off for this project/),
      ]);
      expect([context, copy.providerConsequence]).toEqual([
        context,
        expect.stringMatching(/^Until it has one, /),
      ]);
    }

    // Insights are still found with AI off: the detectors use no AI.
    expect(
      PROJECT_AI_NOTICE_CONTEXT_COPY[ProjectAiNoticeContext.Insights]
        .aiOffDescription,
    ).toContain("Insights are still found");
  });

  test("the notices have test ids of their own", () => {
    expect(
      new Set([
        PROJECT_AI_OFF_NOTICE_TEST_ID,
        PROJECT_AI_OFF_SENTENCE_TEST_ID,
        PROJECT_AI_PROVIDER_NOTICE_TEST_ID,
        ENABLE_AI_NOTICE_SWITCH_TEST_ID,
        ENABLE_AI_SWITCH_TEST_ID,
        AI_LANE_SWITCHES_TEST_ID[AiLane.Incident],
        AI_LANE_SWITCHES_TEST_ID[AiLane.Alert],
        AI_LANE_ADVANCED_SECTION_TEST_ID[AiLane.Incident],
        AI_LANE_ADVANCED_SECTION_TEST_ID[AiLane.Alert],
        AI_INSIGHTS_SWITCHES_TEST_ID,
      ]).size,
    ).toBe(10);
  });
});

describe("what folded Advanced says", () => {
  // What the three cards that hold Project columns read; the rules tables report through readRules.
  function read(
    lane: AiLane,
    values: Record<string, unknown>,
    cards: Array<AiLaneAdvancedCard> = COLUMN_CARDS,
  ): AiLaneAdvancedState {
    let state: AiLaneAdvancedState = EMPTY_AI_LANE_ADVANCED_STATE;

    for (const card of cards) {
      state = recordAiLaneAdvancedCard({ state, lane, card, item: values });
    }

    return state;
  }

  /*
   * What a lane's rules tables read: the AI rules on both pages, and
   * postmortem rules on the incidents' (0 unless said).
   */
  function readRules(
    state: AiLaneAdvancedState,
    counts: { aiRules: number; postmortem?: number },
    lane: AiLane = AiLane.Incident,
  ): AiLaneAdvancedState {
    let read: AiLaneAdvancedState = recordAiLaneAdvancedRules({
      state,
      card: AiLaneAdvancedCard.AiRules,
      count: counts.aiRules,
    });

    if (lane === AiLane.Incident) {
      read = recordAiLaneAdvancedRules({
        state: read,
        card: AiLaneAdvancedCard.PostmortemRules,
        count: counts.postmortem || 0,
      });
    }

    return read;
  }

  test("the three cards hold the lane's six limits, two each, once, and the rules tables none", () => {
    for (const lane of [AiLane.Incident, AiLane.Alert]) {
      for (const card of AI_LANE_ADVANCED_CARDS[lane]) {
        if (isAiLaneRulesCard(card)) {
          expect([card, getAiLaneAdvancedCardColumns(lane, card)]).toEqual([
            card,
            [],
          ]);
        }
      }

      const columns: Array<string> = AI_LANE_ADVANCED_CARDS[lane].flatMap(
        (card: AiLaneAdvancedCard): Array<string> => {
          return getAiLaneAdvancedCardColumns(lane, card);
        },
      );

      expect(columns).toHaveLength(6);
      expect([...columns].sort()).toEqual(
        Object.values(AI_LANE_ADVANCED_COLUMNS[lane]).sort(),
      );
    }
  });

  test("once every card has read and nothing is set, it says what the defaults do", () => {
    const none: { aiRules: number } = { aiRules: 0 };

    expect(
      getAiLaneAdvancedSummary(
        AiLane.Incident,
        readRules(read(AiLane.Incident, {}), none),
      ),
    ).toBe(
      "Every incident is investigated, whatever its severity, fixed while fixing is on, and given a postmortem draft when it resolves. Nothing limits how much OneUptime AI does.",
    );
    expect(
      getAiLaneAdvancedSummary(
        AiLane.Alert,
        readRules(read(AiLane.Alert, {}), none, AiLane.Alert),
      ),
    ).toBe(
      "Every alert is investigated, whatever its severity, and every one is fixed while fixing is on. Nothing limits how much OneUptime AI does.",
    );
  });

  test("on the incident page, until the postmortem rules have read too, it claims nothing", () => {
    expect(
      getAiLaneAdvancedSummary(
        AiLane.Incident,
        readRules(read(AiLane.Incident, {}), { aiRules: 0 }, AiLane.Alert),
      ),
    ).toBeUndefined();
  });

  test("until the rules tables have read, it claims nothing about the defaults", () => {
    expect(
      getAiLaneAdvancedSummary(AiLane.Incident, read(AiLane.Incident, {})),
    ).toBeUndefined();
    expect(
      getAiLaneAdvancedSummary(AiLane.Alert, read(AiLane.Alert, {})),
    ).toBeUndefined();
    // The AI rules read, the postmortem rules not yet.
    expect(
      getAiLaneAdvancedSummary(
        AiLane.Incident,
        recordAiLaneAdvancedRules({
          state: read(AiLane.Incident, {}),
          card: AiLaneAdvancedCard.AiRules,
          count: 0,
        }),
      ),
    ).toBeUndefined();
  });

  test("an enabled rule in either table makes it Configured, with no defaults claim", () => {
    for (const counts of [
      { aiRules: 1 },
      { aiRules: 2, postmortem: 0 },
      { aiRules: 0, postmortem: 3 },
    ]) {
      const state: AiLaneAdvancedState = readRules(
        read(AiLane.Incident, {}),
        counts,
      );

      expect(isAiLaneAdvancedConfigured(AiLane.Incident, state)).toBe(true);
      expect(getAiLaneAdvancedSummary(AiLane.Incident, state)).toBeUndefined();
    }
  });

  test("before every card has read, it claims nothing", () => {
    expect(
      getAiLaneAdvancedSummary(
        AiLane.Incident,
        read(AiLane.Incident, {}, [AiLaneAdvancedCard.WhichAreInvestigated]),
      ),
    ).toBeUndefined();
  });

  test("any limit set - 0 included, which pauses - makes it Configured, with no defaults claim", () => {
    for (const lane of [AiLane.Incident, AiLane.Alert]) {
      for (const column of Object.values(AI_LANE_ADVANCED_COLUMNS[lane])) {
        const state: AiLaneAdvancedState = read(lane, { [column]: 0 });

        expect([column, isAiLaneAdvancedConfigured(lane, state)]).toEqual([
          column,
          true,
        ]);
        expect([column, getAiLaneAdvancedSummary(lane, state)]).toEqual([
          column,
          undefined,
        ]);
      }
    }
  });

  test("the other lane's limits are not this lane's", () => {
    expect(
      isAiLaneAdvancedConfigured(
        AiLane.Incident,
        read(AiLane.Incident, { alertAiDailyFixTaskLimit: 0 }),
      ),
    ).toBe(false);
  });

  test("what counts as set", () => {
    expect(isAiLaneAdvancedValueSet(null)).toBe(false);
    expect(isAiLaneAdvancedValueSet(undefined)).toBe(false);
    expect(isAiLaneAdvancedValueSet("")).toBe(false);
    expect(isAiLaneAdvancedValueSet(Number.NaN)).toBe(false);
    expect(isAiLaneAdvancedValueSet(0)).toBe(true);
    expect(isAiLaneAdvancedValueSet(30)).toBe(true);
    // A picked severity, as the card reads it.
    expect(isAiLaneAdvancedValueSet({ name: "Critical" })).toBe(true);
  });

  test("a card reading again replaces what it read before", () => {
    let state: AiLaneAdvancedState = read(AiLane.Incident, {
      incidentAiDailyFixTaskLimit: 5,
    });

    expect(isAiLaneAdvancedConfigured(AiLane.Incident, state)).toBe(true);

    state = recordAiLaneAdvancedCard({
      state,
      lane: AiLane.Incident,
      card: AiLaneAdvancedCard.DailyLimits,
      item: {},
    });

    expect(isAiLaneAdvancedConfigured(AiLane.Incident, state)).toBe(false);
    expect(state.loadedCards).toHaveLength(3);
  });

  test("a rules table reading again replaces its count", () => {
    let state: AiLaneAdvancedState = readRules(
      read(AiLane.Alert, {}),
      { aiRules: 3 },
      AiLane.Alert,
    );

    expect(isAiLaneAdvancedConfigured(AiLane.Alert, state)).toBe(true);

    state = recordAiLaneAdvancedRules({
      state,
      card: AiLaneAdvancedCard.AiRules,
      count: 0,
    });

    expect(isAiLaneAdvancedConfigured(AiLane.Alert, state)).toBe(false);
    // The alert page's four cards: the AI rules and the three of limits.
    expect(state.loadedCards).toHaveLength(4);
  });
});

describe("the old pages' wording is gone from the dashboard", () => {
  const sources: Array<string> = listSources(DASHBOARD_SRC);

  test.each([
    "Automatic Incident Investigation",
    "Automatic Alert Investigation",
    "Automatically Investigate Incidents",
    "Automatically Investigate Alerts",
    "Instrumentation PRs From Inconclusive Investigations",
    "Enable Automatic Incident Code Fixes",
    "Enable Automatic Alert Code Fixes",
    "Automatic Postmortem Draft",
    "Draft a postmortem automatically when an incident resolves",
    "Enable AI Insights (proactive telemetry watch)",
    "Automatically open fix PRs from insights",
    "Auto-archive expected-denial exceptions",
    "Edit AI Features",
    "Requires an LLM provider to be configured in Project Settings > AI > LLM Providers.",
    "deterministic statistical sensors file quiet insights",
  ])("%s", (text: string) => {
    // In code: the comments that say what was replaced may name it.
    const using: Array<string> = sources
      .filter((file: string): boolean => {
        return readSource(file).includes(text);
      })
      .map((file: string): string => {
        return path.relative(DASHBOARD_SRC, file);
      });

    expect(using).toEqual([]);
  });
});

describe("translations", () => {
  // New with this change: every locale has its own words for them.
  const strings: Array<string> = Array.from(
    new Set([
      ...ALL_SWITCHES.flatMap(
        (definition: ProjectAiSwitchDefinition<string>): Array<string> => {
          return [
            definition.title,
            definition.description,
            ...(definition.note ? [definition.note] : []),
          ];
        },
      ),
      ...[AiLane.Incident, AiLane.Alert].flatMap(
        (lane: AiLane): Array<string> => {
          return [
            AI_LANE_PAGE_COPY[lane].switchesCardTitle,
            AI_LANE_PAGE_COPY[lane].switchesCardDescription,
            AI_LANE_PAGE_COPY[lane].advancedDescription,
            AI_LANE_PAGE_COPY[lane].advancedDefaultsSummary,
          ];
        },
      ),
      AiInsightsSettingsCopy.cardDescription,
      EnableAiCopy.turnOffConfirmTitle,
      EnableAiCopy.turnOffConfirmDescription,
      EnableAiCopy.turnOffConfirmButton,
      ...Object.values(PROJECT_AI_NOTICE_CONTEXT_COPY).flatMap(
        (copy: {
          aiOffDescription: string;
          providerConsequence: string;
        }): Array<string> => {
          return [copy.aiOffDescription, copy.providerConsequence];
        },
      ),
      ProjectAiNoticeCopy.aiOnDescription,
      ProjectAiNoticeCopy.providerMissing,
      ProjectAiNoticeCopy.providerNoDefault,
      ProjectAiNoticeCopy.addProviderLink,
      ProjectAiNoticeCopy.chooseDefaultProviderLink,
      // The Advanced cards, written on the pages themselves.
      "Which incidents are investigated",
      "Which alerts are investigated",
      "Every new incident is investigated unless you narrow it down here.",
      "Every new alert is investigated unless you narrow it down here.",
      "Investigation limits",
      "Investigations start right away and run until they are done, within the project's time limit per run, unless you set a limit here.",
      "Daily limits",
      "How much incident AI work may run each day (UTC). Ask AI is never limited.",
      "How much alert AI work may run each day (UTC). Ask AI is never limited.",
      "The most tokens incident AI work may use each day: investigations, remediation and fix tasks. Leave empty for no limit, or set 0 to pause it.",
      "The most tokens alert AI work may use each day: investigations, remediation and fix tasks. Leave empty for no limit, or set 0 to pause it.",
      "How many fix pull requests OneUptime AI may start for incidents each day. Leave empty for no limit, or 0 to pause them.",
      "How many fix pull requests OneUptime AI may start for alerts each day. Leave empty for no limit, or 0 to pause them.",
      /*
       * An empty investigation time limit is the project's time limit per
       * run (issue #6440), no longer "No time limit".
       */
      "The project's time limit",
      "An incident investigation stops after this many minutes and reports what it found. Leave empty for the project's time limit: 120 minutes by default.",
      "An alert investigation stops after this many minutes and reports what it found. Leave empty for the project's time limit: 120 minutes by default.",
    ]),
  );

  // Names and sentences every locale already had, kept as they were.
  const existing: Array<string> = [
    EnableAiCopy.cardTitle,
    EnableAiCopy.cardDescription,
    EnableAiCopy.switchTitle,
    EnableAiCopy.switchDescription,
    EnableAiCopy.whoCanTurnOn,
    AiInsightsSettingsCopy.cardTitle,
    "Minimum Severity To Investigate",
    "Re-investigation Cooldown (Minutes)",
    "Max Concurrent Incident Investigations",
    "Max Concurrent Alert Investigations",
    "Incident Investigation Time Limit (Minutes)",
    "Alert Investigation Time Limit (Minutes)",
    "Daily Incident AI Token Limit",
    "Daily Alert AI Token Limit",
    "Daily Incident AI Fix Task Limit",
    "Daily Alert AI Fix Task Limit",
    "Every severity",
    "No cooldown",
    "No limit",
    "Configured",
    "Advanced",
  ];

  test("en.json maps every string to itself", () => {
    const english: Record<string, unknown> = readLocale("en");

    // A list that found nothing would pass vacuously.
    expect(strings.length).toBeGreaterThan(40);

    for (const text of [...strings, ...existing]) {
      expect([text, english[text]]).toEqual([text, text]);
    }
  });

  test.each(OTHER_LOCALES)(
    "%s has its own words for every new string",
    (locale: string) => {
      const translations: Record<string, unknown> = readLocale(locale);

      for (const text of strings) {
        expect([text, typeof translations[text]]).toEqual([text, "string"]);
        expect([text, translations[text]]).not.toEqual([text, text]);
      }

      for (const text of existing) {
        expect([text, typeof translations[text]]).toEqual([text, "string"]);
      }
    },
  );
});
