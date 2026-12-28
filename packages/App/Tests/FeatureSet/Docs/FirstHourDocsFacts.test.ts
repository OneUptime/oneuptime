import { SUPPORTED_DOCS_LANGUAGE_CODES } from "../../../FeatureSet/Docs/Utils/I18n";
import {
  GUIDED_SETUP_POLICY_NAME,
  WhoIsToldFacts,
  WhoIsToldMode,
  buildFirstOnCallPolicy,
  getFirstOnCallPolicyName,
  getWhoIsToldMode,
} from "Common/Utils/GuidedSetup/OnCallPolicyRecords";
import { PAGE_FOR_EVERY_NEW_INCIDENT_AND_ALERT_KEY } from "Common/Types/OnCallDutyPolicy/EveryNewEventRules";
import {
  dashboardTranslator,
  drawnActionLabel,
  drawnDashboardLabel,
} from "./DocsDashboardLabels";
import { describe, expect, it } from "@jest/globals";
import fs from "fs";
import path from "path";
import { readRustModuleSource } from "Common/Tests/Helpers/RustSource";

/*
 * A NEW PERSON'S FIRST HOUR, AS THE DOCS TELL IT.
 *
 * Four docs pages say what a newcomer meets while they set up who is told
 * when something breaks:
 *
 *   - the Quickstart's "Monitor your website" and "Get paged when it goes
 *     down": a project's first on-call policy is made by the website guided
 *     setup (#7332), paging for every new incident and alert, and the rule
 *     it adds is listed under Incidents > Rules > On-Call Rules, matching
 *     All incidents - so the Quickstart never asks the reader the
 *     create form's "Page this policy for every new incident and alert";
 *   - On-Call Policies' "Create a policy", and the On-Call overview's "Run
 *     the policy automatically": when that switch is asked, and what it adds;
 *   - How OneUptime Reaches You's setup checklist: "Staying informed" names
 *     push only for an update that reaches the reader no other way.
 *
 * Markdown is not compiled, so these tests read the sources of truth - the
 * create form, the shared rule (EveryNewEventRules), the policy service, the
 * rule form's match choice, the setup checklist - and hold every language's
 * page to them, with the words that language's Dashboard draws.
 */

const PACKAGES: string = path.resolve(__dirname, "../../../..");
const REPO_ROOT: string = path.resolve(PACKAGES, "..");
const CONTENT: string = path.resolve(
  __dirname,
  "../../../FeatureSet/Docs/Content",
);

const QUICKSTART: string = "introduction/quickstart.md";
const POLICIES: string = "on-call/policies.md";
const ON_CALL: string = "on-call/index.md";
const REACHING_YOU: string = "notifications/index.md";

const SWITCH: string = "Page this policy for every new incident and alert";
const STAYING_INFORMED: string = "Staying informed";

function read(...segments: Array<string>): string {
  const fullPath: string = path.join(...segments);

  if (fs.existsSync(fullPath) && fs.statSync(fullPath).isDirectory()) {
    return readRustModuleSource(fullPath);
  }

  return fs.readFileSync(fullPath, "utf8");
}

function page(language: string, relative: string): string {
  return read(CONTENT, language, relative);
}

function lineWith(markdown: string, needle: string): number {
  return markdown.split("\n").findIndex((line: string): boolean => {
    return line.includes(needle);
  });
}

const FORM: string = read(
  PACKAGES,
  "App/FeatureSet/Dashboard/src/Components/OnCallPolicy/OnCallPolicyCreateForm.ts",
);
const RULES: string = read(
  PACKAGES,
  "Common/Types/OnCallDutyPolicy/EveryNewEventRules.ts",
);
const ONCALL_HOOKS: string = read(
  REPO_ROOT,
  "rust/crates/ou-domain-incidents/src/hooks/oncall",
);
const PG_SCHEMA: string = read(
  REPO_ROOT,
  "rust/crates/ou-db-pg/baseline/schema.sql",
);

const TRANSLATIONS: Array<string> = SUPPORTED_DOCS_LANGUAGE_CODES.filter(
  (language: string): boolean => {
    return language !== "en";
  },
);

describe("the Quickstart's first on-call policy", () => {
  const english: string = page("en", QUICKSTART);
  const firstPolicy: WhoIsToldFacts = {
    policyCount: 0,
    incidentRuleCount: 0,
    alertRuleCount: 0,
    mayCreatePolicy: true,
    mayAddEscalationRules: true,
    mayAddRules: true,
  };

  it("is made by the website setup, paging for every new incident and alert, so the switch is never asked", () => {
    const create: { miscDataProps: Record<string, unknown> } =
      buildFirstOnCallPolicy({ userIds: ["you"], teamIds: [] });

    expect(
      create.miscDataProps[PAGE_FOR_EVERY_NEW_INCIDENT_AND_ALERT_KEY],
    ).toBe(true);
    expect(english).toContain(
      `this makes **${GUIDED_SETUP_POLICY_NAME}**, which pages you for every new incident and alert in the project`,
    );
    expect(english).not.toContain(`**${SWITCH}**`);
  });

  it("is made only where the project has no on-call policy or rule yet, as the setup decides", () => {
    expect(getWhoIsToldMode(firstPolicy)).toBe(WhoIsToldMode.CreatePolicy);
    expect(getWhoIsToldMode({ ...firstPolicy, policyCount: 1 })).toBe(
      WhoIsToldMode.ExistingPolicy,
    );
    expect(getWhoIsToldMode({ ...firstPolicy, incidentRuleCount: 1 })).toBe(
      WhoIsToldMode.ExistingPolicy,
    );
    // The Quickstart walks a new project: its policy is the setup's.
    expect(english).toContain(
      `The website setup already made **${GUIDED_SETUP_POLICY_NAME}**`,
    );
  });

  it("finds the rule the switch added where the side menu keeps it, matching All incidents", () => {
    expect(ONCALL_HOOKS).toMatch(
      /registry\.register\(\s*"OnCallDutyPolicy",\s*Arc::new\(PolicyHooks\b/,
    );
    // It reads the switch under the key the setup sends.
    expect(ONCALL_HOOKS).toContain(
      `const PAGE_FOR_EVERY_NEW_INCIDENT_AND_ALERT_KEY: &str = "${PAGE_FOR_EVERY_NEW_INCIDENT_AND_ALERT_KEY}";`,
    );

    // What the rule form calls a rule with no conditions.
    expect(
      read(
        PACKAGES,
        "Common/UI/Components/RuleCriteria/RuleCriteriaSubjectCopy.ts",
      ),
    ).toContain('all: translationKey("All incidents")');

    expect(english).toContain(
      "Two on-call rules run the policy: one for every new incident and one for every new alert.",
    );
    expect(english).toContain(
      "expand **Rules** in the side menu and choose **On-Call Rules**: it matches **All incidents**.",
    );
  });

  it("no longer walks the reader through making that rule by hand", () => {
    expect(english).not.toContain("### Page it for every incident");
    expect(english).not.toContain("On **Match Criteria**, leave");
  });
});

describe("On-Call Policies and the On-Call overview", () => {
  it("say when the switch is asked: a project's first policy, of people who may add on-call rules", () => {
    for (const condition of [
      "facts.mayAddRules",
      "facts.policyCount === 0",
      "facts.incidentRuleCount === 0",
      "facts.alertRuleCount === 0",
    ]) {
      expect(RULES).toContain(condition);
    }

    /*
     * A later policy is asked too, off to start with (#7371): its dialog
     * hid the switch with nothing in its place, and a second policy was
     * saved paging nobody.
     */
    expect(RULES).toContain(
      "return kind !== EveryNewEventRulesOfferKind.LaterPolicy;",
    );

    const policies: string = page("en", POLICIES);

    expect(policies).toContain(
      `The form also asks **${SWITCH}**, of people who may add on-call rules.`,
    );
    expect(policies).toContain(
      "It starts on for a project's first policy, while the project has no on-call policy and no on-call rule, and off for any later one",
    );
    expect(policies).toContain(
      "Left off, a policy pages nobody until a rule, a monitor or a person runs it.",
    );
  });

  it("say what it adds: a rule for incidents and one for alerts, where those rules are listed", () => {
    expect(PG_SCHEMA).toContain('CREATE TABLE public."IncidentOnCallRule"');
    expect(PG_SCHEMA).toContain('CREATE TABLE public."AlertOnCallRule"');

    expect(page("en", POLICIES)).toContain(
      "It adds a rule under **Incidents → Rules → On-Call Rules** and one under **Alerts → Rules → On-Call Rules**, each matching everything and running this policy.",
    );
  });

  it("the overview's set-up steps let the first policy do it as it is created", () => {
    // The create form asks it, on to start with unless the policy is a later one.
    expect(FORM).toContain(`translationKey("${SWITCH}")`);
    expect(FORM).toContain(
      "defaultValue: options.everyNewEventRulesStartsOn !== false,",
    );
    expect(page("en", ON_CALL)).toContain(
      `A project's first policy can do this as it is created: leave **${SWITCH}** on. A later policy is asked the same, off to start with.`,
    );
  });
});

describe("the setup checklist names push only when nothing else carries the update", () => {
  it("as the checklist does: push is the one channel named only when alone", () => {
    const checklist: string = read(
      PACKAGES,
      "App/FeatureSet/Dashboard/src/Components/UserSettings/SetupChecklist/useSetupChecklist.ts",
    );
    const model: string = read(
      PACKAGES,
      "App/FeatureSet/Dashboard/src/Components/UserSettings/SetupChecklist/ChecklistModel.ts",
    );

    expect(checklist).toContain(
      'export const CHANNELS_NAMED_ONLY_WHEN_ALONE: ReadonlyArray<string> = ["Push"];',
    );
    expect(model).toContain(`title: "${STAYING_INFORMED}",`);

    expect(page("en", REACHING_YOU)).toContain(
      `**${STAYING_INFORMED}** names Push only for an update that reaches you no other way: every update a new member gets by push goes by email as well.`,
    );
  });
});

describe("every translation tells the same story, where the English does", () => {
  const ENGLISH_LINES: Record<string, number> = {
    [POLICIES]: lineWith(page("en", POLICIES), `**${SWITCH}**`),
    [ON_CALL]: lineWith(page("en", ON_CALL), `**${SWITCH}**`),
    [REACHING_YOU]: lineWith(
      page("en", REACHING_YOU),
      `**${STAYING_INFORMED}** names Push only`,
    ),
  };

  it("finds each sentence in the English pages", () => {
    for (const [relative, line] of Object.entries(ENGLISH_LINES)) {
      expect({ relative, found: line >= 0 }).toEqual({
        relative,
        found: true,
      });
    }
  });

  it.each(TRANSLATIONS)(
    "%s names the switch as its Dashboard draws it, on the English line",
    (language: string) => {
      const drawn: string = drawnDashboardLabel(language, SWITCH);

      // The switch is translated in every Dashboard language.
      expect(drawn).not.toBe(SWITCH);

      for (const relative of [POLICIES, ON_CALL]) {
        const lines: Array<string> = page(language, relative).split("\n");

        expect({
          relative,
          line: lines[ENGLISH_LINES[relative]!]!.includes(`**${drawn}**`),
        }).toEqual({ relative, line: true });
      }
    },
  );

  it.each(TRANSLATIONS)(
    "%s names its own Staying informed on the push line, as the English does",
    (language: string) => {
      const lines: Array<string> = page(language, REACHING_YOU).split("\n");
      const drawn: string = drawnDashboardLabel(language, STAYING_INFORMED);

      expect(lines[ENGLISH_LINES[REACHING_YOU]!]).toContain(`**${drawn}**`);
    },
  );

  it.each(TRANSLATIONS)(
    "%s's Quickstart names the policy the website setup makes, as it names it for this reader, never the create form's switch",
    (language: string) => {
      const quickstart: string = page(language, QUICKSTART);
      // The setup names the policy with this reader's translator (#7995, #8329).
      const policyName: string = `**${getFirstOnCallPolicyName(
        dashboardTranslator(language),
      )}**`;
      const englishName: string = `**${GUIDED_SETUP_POLICY_NAME}**`;

      expect(quickstart).not.toContain(
        `**${drawnDashboardLabel(language, SWITCH)}**`,
      );
      expect(policyName).not.toBe(englishName);
      expect(quickstart.split(policyName).length).toBe(
        page("en", QUICKSTART).split(englishName).length,
      );
      expect(quickstart).not.toContain(GUIDED_SETUP_POLICY_NAME);
    },
  );

  it.each(TRANSLATIONS)(
    "%s no longer walks the reader through the rule by hand",
    (language: string) => {
      const quickstart: string = page(language, QUICKSTART);
      const createRule: string = drawnActionLabel(
        language,
        "Create Incident On-Call Rule",
      );

      // The button is still named, once: to add a rule of one's own.
      expect(quickstart.split(`**${createRule}**`).length - 1).toBe(1);
    },
  );
});
