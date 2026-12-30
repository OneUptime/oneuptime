import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { readRustModuleSource } from "Common/Tests/Helpers/RustSource";
import { PAGE_FOR_EVERY_NEW_INCIDENT_AND_ALERT_KEY } from "Common/Types/OnCallDutyPolicy/EveryNewEventRules";

/*
 * WHO IS TOLD WHEN SOMETHING BREAKS - SAID IN A NEW PERSON'S FIRST HOUR.
 *
 * Someone new asks one thing of a monitoring product before anything else:
 * when my site goes down, will I hear about it? OneUptime's answer was right
 * and nowhere on screen:
 *
 *   - a monitor's default criteria open an incident when it goes down (an
 *     alert, for the few types whose trouble is not an outage);
 *   - an incident (or alert) nobody owns is emailed to the project's owners -
 *     the person who made the project, at first - with "Incident created"
 *     emails on for every member from the start;
 *   - an on-call policy pages nobody until an on-call rule or a monitor
 *     names it.
 *
 * Three sentences now say so where the newcomer is: Create Monitor's card,
 * the Home checklist's on-call step, and Create On-Call Policy's "Page this
 * policy for every new incident and alert". This suite holds each one to
 * the code that makes it true, and to all 17 locales, so the words cannot
 * drift from what happens or fall back to English in one language.
 */

const PACKAGES: string = path.join(__dirname, "..", "..", "..");
const REPO_ROOT: string = path.join(PACKAGES, "..");
const DASHBOARD_SRC: string = path.join(
  PACKAGES,
  "App",
  "FeatureSet",
  "Dashboard",
  "src",
);
const LOCALES_DIR: string = path.join(DASHBOARD_SRC, "Locales");

function read(...segments: Array<string>): string {
  const fullPath: string = path.join(...segments);

  if (fs.existsSync(fullPath) && fs.statSync(fullPath).isDirectory()) {
    return readRustModuleSource(fullPath);
  }

  return fs.readFileSync(fullPath, "utf8");
}

/*
 * It said "... and emails the Project Owners." until #7055: wrong in a
 * project whose on-call rule pages somebody for every new incident, which
 * the newcomer walks met three times. Who is told depends on the project,
 * so the step after the first says it for the monitor the form holds (When
 * this goes down, from the resolver a saved monitor's overview reads). It
 * named it "the Criteria step"; since the first step was named for what it
 * holds (#7463), What to Monitor, the card says the next step.
 */
const CREATE_MONITOR_DESCRIPTION: string =
  "Pick what to monitor and give it a name. Everything else starts with defaults you can change. When something goes wrong, OneUptime opens an incident or alert, and the next step shows who is told.";

const PREVIOUS_CREATE_MONITOR_DESCRIPTION: string =
  "Pick what to monitor and give it a name. Everything else starts with defaults you can change. When something goes wrong, OneUptime opens an incident or alert and emails the Project Owners.";

const CRITERIA_STEP_CREATE_MONITOR_DESCRIPTION: string =
  "Pick what to monitor and give it a name. Everything else starts with defaults you can change. When something goes wrong, OneUptime opens an incident or alert, and the Criteria step shows who is told.";

const WHITESPACE_RUN: RegExp = /\s+/g;

/*
 * The Welcome checklist ticks its steps on outcomes since #6803, and each
 * step says when it is done: the on-call step's sentence gained "Done when
 * ...", and still says who is told until then. Its guided setup ends in a
 * test page, and the step ticks once one is acknowledged, so that is what
 * "Done when" says since #6937.
 */
const ON_CALL_STEP_DESCRIPTION: string =
  "Page the right person when an incident or alert opens. Done when a test page is acknowledged. Until then, the Project Owners get an email.";

const PREVIOUS_ON_CALL_STEP_DESCRIPTION: string =
  "Page the right person when an incident or alert opens. Until then, the Project Owners get an email.";

const RULE_ON_CALL_STEP_DESCRIPTION: string =
  "Page the right person when an incident or alert opens. Done when an on-call rule runs a policy that reaches someone. Until then, the Project Owners get an email.";

const EVERY_NEW_EVENT_TITLE: string =
  "Page this policy for every new incident and alert";

const EVERY_NEW_EVENT_DESCRIPTION: string =
  "Adds an on-call rule for incidents and one for alerts. A policy pages nobody until a rule or a monitor triggers it.";

const NEW_SENTENCES: Array<string> = [
  CREATE_MONITOR_DESCRIPTION,
  ON_CALL_STEP_DESCRIPTION,
  EVERY_NEW_EVENT_TITLE,
  EVERY_NEW_EVENT_DESCRIPTION,
];

// The sentences they replaced: no longer drawn anywhere.
const RETIRED_SENTENCES: Array<string> = [
  "Pick what to monitor and give it a name. Everything else starts with defaults you can change.",
  "Route alerts and incidents to the right person at the right time.",
  PREVIOUS_ON_CALL_STEP_DESCRIPTION,
  PREVIOUS_CREATE_MONITOR_DESCRIPTION,
  CRITERIA_STEP_CREATE_MONITOR_DESCRIPTION,
  RULE_ON_CALL_STEP_DESCRIPTION,
];

/*
 * The switch's first words, before its UI review: "it", under "Who gets
 * paged first?", could be the person just added, and the description said
 * why before it said what. Renamed in every locale, translations kept.
 */
const RETIRED_SWITCH_WORDS: Array<string> = [
  "Page it for every new incident and alert",
  "A policy pages nobody until a rule or a monitor names it. This adds one rule for incidents and one for alerts.",
];

type Locale = Record<string, unknown>;

const locales: Record<string, Locale> = {};

for (const file of fs.readdirSync(LOCALES_DIR)) {
  if (file.endsWith(".json")) {
    locales[file.replace(".json", "")] = JSON.parse(
      read(LOCALES_DIR, file),
    ) as Locale;
  }
}

const NON_ENGLISH: Array<string> = Object.keys(locales)
  .filter((code: string): boolean => {
    return code !== "en";
  })
  .sort();

describe("where the newcomer reads it", () => {
  test("Create Monitor's card says where it shows who is told when it goes down", () => {
    const page: string = read(DASHBOARD_SRC, "Pages", "Monitor", "Create.tsx");

    expect(page).toContain(`"${CREATE_MONITOR_DESCRIPTION}"`);
    // And the next step, Criteria, does show it, for the monitor the form holds.
    expect(page).toContain("<MonitorDraftWhoIsTold");
    expect(page.indexOf("<MonitorDraftWhoIsTold")).toBeGreaterThan(
      page.indexOf('stepId: "criteria"'),
    );
    expect(page.indexOf("<MonitorDraftWhoIsTold")).toBeLessThan(
      page.indexOf('stepId: "monitoring-interval"'),
    );
  });

  test("the Home checklist's on-call step says who is told until there is a policy", () => {
    const checklist: string = read(
      DASHBOARD_SRC,
      "Components",
      "Home",
      "WelcomeChecklist",
      "WelcomeChecklistCatalog.ts",
    ).replace(WHITESPACE_RUN, " ");
    const start: number = checklist.indexOf("step: WelcomeStep.OnCall,");
    const step: string = checklist.slice(
      start,
      checklist.indexOf("step: WelcomeStep.StatusPage,", start),
    );

    expect(start).toBeGreaterThan(-1);
    expect(step).toContain('title: translationKey("Set up an on-call policy")');
    expect(step).toContain(`"${ON_CALL_STEP_DESCRIPTION}"`);
  });

  test("Create On-Call Policy asks to page for every new incident and alert", () => {
    const form: string = read(
      DASHBOARD_SRC,
      "Components",
      "OnCallPolicy",
      "OnCallPolicyCreateForm.ts",
    );

    expect(form).toContain(`translationKey("${EVERY_NEW_EVENT_TITLE}")`);
    expect(form.replace(WHITESPACE_RUN, " ")).toContain(
      `translationKey( "${EVERY_NEW_EVENT_DESCRIPTION}", )`,
    );
  });

  test("the sentences they replaced are drawn nowhere", () => {
    const sources: Array<string> = [
      read(DASHBOARD_SRC, "Pages", "Monitor", "Create.tsx"),
      read(DASHBOARD_SRC, "Components", "Home", "GettingStarted.tsx"),
      read(
        DASHBOARD_SRC,
        "Components",
        "Home",
        "WelcomeChecklist",
        "WelcomeChecklistCatalog.ts",
      ),
    ];

    for (const retired of RETIRED_SENTENCES) {
      for (const source of sources) {
        expect(source).not.toContain(`"${retired}"`);
      }
    }
  });
});

describe("what makes the words true", () => {
  test("each monitor type's default trouble criterion opens an incident or an alert", () => {
    const criteria: string = read(
      PACKAGES,
      "Common",
      "Types",
      "Monitor",
      "MonitorCriteriaInstance.ts",
    );
    const start: number = criteria.indexOf(
      "public static getDefaultOfflineMonitorCriteriaInstance(",
    );
    const offline: string = criteria.slice(
      start,
      criteria.indexOf("\n  public static", start + 1),
    );
    const branches: Array<string> = offline
      .split("monitorCriteriaInstance.data = {")
      .slice(1);

    // Every type the function sets up, and the many it does.
    expect(branches.length).toBeGreaterThan(10);

    for (const branch of branches) {
      expect(
        branch.includes("createIncidents: true,") ||
          branch.includes("createAlerts: true,"),
      ).toBe(true);
    }

    // An outage opens an incident: the first branch is Ping, Port and Server.
    expect(branches[0]).toContain("createIncidents: true,");
  });

  test.each([
    [
      "IncidentOwner:SendCreatedResourceEmail",
      "OwnerNotificationKind::IncidentCreated",
      "isOwnerNotifiedOfResourceCreation",
      "IncidentOwnerResourceCreated.hbs",
    ],
    [
      "AlertOwner:SendCreatedResourceEmail",
      "OwnerNotificationKind::AlertCreated",
      "isOwnerNotifiedOfAlertCreation",
      "AlertOwnerResourceCreated.hbs",
    ],
  ])(
    "Rust owner-notification dispatch registers %s and its created-resource email template",
    (
      jobName: string,
      kindVariant: string,
      notifiedColumn: string,
      templateName: string,
    ) => {
      const dispatch: string = read(
        REPO_ROOT,
        "rust",
        "crates",
        "ou-workers",
        "src",
        "owner_dispatch.rs",
      );
      const templates: string = read(
        REPO_ROOT,
        "rust",
        "crates",
        "ou-notifications",
        "src",
        "email_templates.rs",
      );

      expect(dispatch).toContain(`"${jobName}"`);
      expect(dispatch).toContain(kindVariant);
      expect(dispatch).toContain(`"${notifiedColumn}"`);
      expect(templates).toContain(`"${templateName}"`);
    },
  );

  test("incident and alert owner-created notification settings are defined in Common and the Rust schema", () => {
    const eventTypes: string = read(
      PACKAGES,
      "Common",
      "Types",
      "NotificationSetting",
      "NotificationSettingEventType.ts",
    );
    const schema: string = read(
      REPO_ROOT,
      "rust",
      "crates",
      "ou-db-pg",
      "baseline",
      "schema.sql",
    );
    const dataMigrations: string = read(
      REPO_ROOT,
      "rust",
      "crates",
      "ou-db-pg",
      "baseline",
      "data_migrations.txt",
    );

    expect(eventTypes).toContain("SEND_INCIDENT_CREATED_OWNER_NOTIFICATION");
    expect(eventTypes).toContain("SEND_ALERT_CREATED_OWNER_NOTIFICATION");
    expect(schema).toContain('CREATE TABLE public."UserNotificationSetting"');
    expect(schema).toContain('"alertByEmail" boolean');
    expect(dataMigrations).toContain("MigrateDefaultUserNotificationSetting");
  });

  test("the on-call policy create contract and Rust policy hook/tables wire every-new-event rules", () => {
    const contract: string = read(
      PACKAGES,
      "Common",
      "Types",
      "OnCallDutyPolicy",
      "EveryNewEventRules.ts",
    );
    const form: string = read(
      DASHBOARD_SRC,
      "Components",
      "OnCallPolicy",
      "OnCallPolicyCreateForm.ts",
    );
    const oncallHooks: string = read(
      REPO_ROOT,
      "rust",
      "crates",
      "ou-domain-incidents",
      "src",
      "hooks",
      "oncall",
    );
    const schema: string = read(
      REPO_ROOT,
      "rust",
      "crates",
      "ou-db-pg",
      "baseline",
      "schema.sql",
    );

    expect(contract).toContain(
      "export const readPageForEveryNewIncidentAndAlert",
    );
    expect(form).toContain("PAGE_FOR_EVERY_NEW_INCIDENT_AND_ALERT_KEY");
    expect(oncallHooks).toMatch(
      /registry\.register\(\s*"OnCallDutyPolicy",\s*Arc::new\(PolicyHooks\b/,
    );
    // The hook reads the choice under the key the form sends it.
    expect(oncallHooks).toContain(
      `const PAGE_FOR_EVERY_NEW_INCIDENT_AND_ALERT_KEY: &str = "${PAGE_FOR_EVERY_NEW_INCIDENT_AND_ALERT_KEY}";`,
    );
    expect(oncallHooks).toContain(
      'for rule_table_name in ["IncidentOnCallRule", "AlertOnCallRule"] {',
    );
    expect(schema).toContain('CREATE TABLE public."IncidentOnCallRule"');
    expect(schema).toContain('CREATE TABLE public."AlertOnCallRule"');
  });
});

describe("in every language", () => {
  test("English maps each sentence to itself", () => {
    for (const sentence of NEW_SENTENCES) {
      expect([sentence, locales["en"]![sentence]]).toEqual([
        sentence,
        sentence,
      ]);
    }
  });

  test("all 18 locales are here", () => {
    expect(Object.keys(locales)).toHaveLength(18);
  });

  test.each(NON_ENGLISH)("%s translates every sentence", (code: string) => {
    for (const sentence of NEW_SENTENCES) {
      const value: unknown = locales[code]![sentence];

      expect([sentence, typeof value]).toEqual([sentence, "string"]);
      expect([sentence, value]).not.toEqual([sentence, sentence]);
      expect((value as string).trim().length).toBeGreaterThan(0);
    }
  });

  test.each(Object.keys(locales).sort())(
    "%s no longer holds the switch's first words",
    (code: string) => {
      for (const retired of RETIRED_SWITCH_WORDS) {
        expect([retired, retired in locales[code]!]).toEqual([retired, false]);
      }
    },
  );

  test.each(NON_ENGLISH)(
    "%s keeps the product's name in Create Monitor's card",
    (code: string) => {
      expect(locales[code]![CREATE_MONITOR_DESCRIPTION]).toContain("OneUptime");
    },
  );

  test.each(NON_ENGLISH)(
    "%s keeps Create Monitor's first two sentences as they were",
    (code: string) => {
      /*
       * The card only gained its last sentence: the translation starts with
       * the one it had.
       */
      const before: string = locales[code]![RETIRED_SENTENCES[0]!] as string;

      expect(typeof before).toBe("string");
      expect(
        (locales[code]![CREATE_MONITOR_DESCRIPTION] as string).startsWith(
          before,
        ),
      ).toBe(true);
    },
  );
});
