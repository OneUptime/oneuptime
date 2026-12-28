// UX rule: Docs/ux/README.md#names
import {
  EXTERNAL_PRODUCT_MENUS,
  MenuCatalog,
  MenuPage,
  PathProblem,
  ProductMenu,
  ProductMenuSection,
  buildMenuCatalog,
  collectPathProblems,
  findMenuPathProblemsInText,
  formatProblems,
  rustSourceTexts,
  scanEnglishDocsTexts,
  scanRustServerTexts,
  scanTypeScriptRoot,
} from "./MenuPaths";
import { FoundText, PACKAGES_ROOT } from "./ProductTextScan";
import { describe, expect, test } from "@jest/globals";
import path from "path";

/*
 * EVERY MENU PATH IN SERVER MESSAGES, COMMON, BOTH DASHBOARDS AND THE ENGLISH
 * DOCS WALKS THROUGH THE REAL MENUS AND TABS (#20955).
 *
 * When a page moves, gets renamed, or folds into a tabbed settings page
 * (such as Alerts → Settings → States & Severities → Alert Severity), any
 * sentence still pointing at the old menu entry fails here with its file and
 * line number.
 */

const CATALOG: MenuCatalog = buildMenuCatalog();

describe("menu catalog read from Dashboard and Admin Dashboard sources", () => {
  test("reads Incidents and Alerts consolidated Settings tabs from their pages", () => {
    const incidents: ProductMenu = CATALOG.menus.get("Incidents")!;
    const incidentSettings: ProductMenuSection = incidents.sections.find(
      (section: ProductMenuSection): boolean => {
        return section.title === "Settings";
      },
    )!;
    const statesAndSeverities: MenuPage = incidentSettings.items.find(
      (item: MenuPage): boolean => {
        return item.title === "States & Severities";
      },
    )!;
    const templatesAndNotes: MenuPage = incidentSettings.items.find(
      (item: MenuPage): boolean => {
        return item.title === "Templates & Notes";
      },
    )!;
    const fieldsAndWorkflow: MenuPage = incidentSettings.items.find(
      (item: MenuPage): boolean => {
        return item.title === "Fields & Workflow";
      },
    )!;

    expect(statesAndSeverities.tabs).toEqual([
      "Incident State",
      "Incident Severity",
    ]);
    expect(templatesAndNotes.tabs).toEqual([
      "Incident Templates",
      "Note Templates",
      "Public Note Approval",
      "Subscriber Notifications",
      "Postmortem Templates",
      "Postmortem Statuses",
    ]);
    expect(fieldsAndWorkflow.tabs).toEqual([
      "Custom Fields",
      "Incident Roles",
      "Measurements",
      "Linked Alerts",
      "Episode Membership",
      "On-Call Policy",
    ]);

    const alerts: ProductMenu = CATALOG.menus.get("Alerts")!;
    const alertSettings: ProductMenuSection = alerts.sections.find(
      (section: ProductMenuSection): boolean => {
        return section.title === "Settings";
      },
    )!;

    expect(
      alertSettings.items.find((item: MenuPage): boolean => {
        return item.title === "States & Severities";
      })?.tabs,
    ).toEqual(["Alert State", "Alert Severity"]);
    expect(
      alertSettings.items.find((item: MenuPage): boolean => {
        return item.title === "Templates & Fields";
      })?.tabs,
    ).toEqual([
      "Note Templates",
      "Custom Fields",
      "Measurements",
      "Episode Membership",
    ]);
  });

  test("includes the shared Workspace section and Admin Dashboard Health log", () => {
    const incidents: ProductMenu = CATALOG.menus.get("Incidents")!;
    const workspace: ProductMenuSection = incidents.sections.find(
      (section: ProductMenuSection): boolean => {
        return section.title === "Workspace";
      },
    )!;

    expect(
      workspace.items.map((item: MenuPage): string => {
        return item.title;
      }),
    ).toEqual(
      expect.arrayContaining([
        "Slack",
        "Microsoft Teams",
        "Mattermost",
        "Matrix",
      ]),
    );

    const health: ProductMenu = CATALOG.menus.get("OneUptime Health")!;
    const healthPages: Array<string> = health.sections.flatMap(
      (section: ProductMenuSection): Array<string> => {
        return section.items.map((item: MenuPage): string => {
          return item.title;
        });
      },
    );

    expect(healthPages).toContain("Health log");
    expect(healthPages).not.toContain("Instance Logs");
  });

  test("every external product menu rule carries a non-empty reason", () => {
    expect(EXTERNAL_PRODUCT_MENUS.length).toBeGreaterThan(0);

    for (const rule of EXTERNAL_PRODUCT_MENUS) {
      expect(rule.prefix.trim().length).toBeGreaterThan(0);
      expect(rule.reason.trim().length).toBeGreaterThan(0);
    }
  });
});

describe("path walker rules", () => {
  test.each([
    "Add one under Incidents > Settings > Incident Severity.",
    "Configure states in Incidents > Settings > Incident State.",
    "Manage templates at Incidents → Settings → Incident Templates.",
    "Add custom fields under Incidents → Settings → Custom Fields.",
    "Add roles under Incidents → Settings → Incident Roles.",
    "Turn it off in Incidents > Settings > Episode Membership.",
    "Add one under Alerts > Settings > Alert Severity.",
    "Turn it off in Alerts > Settings > Episode Membership.",
    "Check the probe in Monitors > Settings > Custom Probes.",
    "Turn it on from Scheduled Maintenance > Events > Subscribe to calendar.",
    "Configure BI in Data & BI > Connections.",
    "Recorded in Admin Dashboard > OneUptime Health > Instance Logs.",
    "Open Incidents > Settings > States & Severities > Nonexistent Tab.",
    "Open Project Settings > Domains.",
  ])("rejects outdated path: %s", (sentence: string) => {
    expect(
      findMenuPathProblemsInText(sentence, CATALOG).length,
    ).toBeGreaterThan(0);
  });

  test.each([
    "Add one under Incidents > Settings > States & Severities > Incident Severity.",
    "Configure states in Incidents → Settings → States & Severities → Incident State.",
    "Manage templates at Incidents → Settings → Templates & Notes → Incident Templates.",
    "Add custom fields under Incidents → Settings → Fields & Workflow → Custom Fields.",
    "Add roles under Incidents → Settings → Fields & Workflow → Incident Roles.",
    "Turn it off in Incidents > Settings > Fields & Workflow > Episode Membership.",
    "Add one under Alerts > Settings > States & Severities > Alert Severity.",
    "Turn it off in Alerts > Settings > Templates & Fields > Episode Membership.",
    "Check the probe in Monitors > Settings > Probes.",
    "Turn it on from Scheduled Maintenance > Overview > Maintenance Calendar.",
    "Configure BI in Data Observability > Usage > BI Dashboards.",
    "Configure BI in Data Observability > BI Dashboards.",
    "Recorded in Admin Dashboard > OneUptime Health > Health log.",
    "Recorded in OneUptime Health > Diagnostics > Health log.",
    "Connect in Incidents > Workspace > Slack.",
    "Open Project Settings > Advanced > Domains.",
    // External product console paths told apart by EXTERNAL_PRODUCT_MENUS:
    "Enable it under APIs & Services > Library in Google Cloud.",
    "Check Security > Access and data control in Google Workspace.",
  ])("accepts valid or external path: %s", (sentence: string) => {
    expect(findMenuPathProblemsInText(sentence, CATALOG)).toEqual([]);
  });

  test("Rust string extractor skips comments and #[cfg(test)] modules", () => {
    const sample: string = [
      "// Incidents > Settings > Incident Severity",
      'const LIVE: &str = "Add one in Alerts > Settings > Alert Severity.";',
      "#[cfg(test)]",
      "mod tests {",
      '    const OLD: &str = "Incidents > Settings > Incident State";',
      "}",
    ].join("\n");

    const extracted: Array<FoundText> = rustSourceTexts(
      "/repo/rust/crates/demo/src/lib.rs",
      sample,
    );

    expect(
      extracted.map((item: FoundText): string => {
        return item.text;
      }),
    ).toEqual(["Add one in Alerts > Settings > Alert Severity."]);
  });
});

describe("menu paths across the product and English docs", () => {
  test("Rust server messages walk through real menus and tabs", () => {
    const problems: Array<PathProblem> = collectPathProblems(
      scanRustServerTexts(),
      CATALOG,
    );

    expect(formatProblems(problems)).toEqual([]);
  });

  test("packages/Common strings walk through real menus and tabs", () => {
    const texts: Array<FoundText> = [
      ...scanTypeScriptRoot(path.join(PACKAGES_ROOT, "Common/Types")),
      ...scanTypeScriptRoot(path.join(PACKAGES_ROOT, "Common/Utils")),
      ...scanTypeScriptRoot(path.join(PACKAGES_ROOT, "Common/UI")),
      ...scanTypeScriptRoot(path.join(PACKAGES_ROOT, "Common/Models")),
    ];
    const problems: Array<PathProblem> = collectPathProblems(texts, CATALOG);

    expect(formatProblems(problems)).toEqual([]);
  });

  test("Dashboard copy walks through real menus and tabs", () => {
    const texts: Array<FoundText> = scanTypeScriptRoot(
      path.join(PACKAGES_ROOT, "App/FeatureSet/Dashboard/src"),
    );
    const problems: Array<PathProblem> = collectPathProblems(texts, CATALOG);

    expect(formatProblems(problems)).toEqual([]);
  });

  test("Admin Dashboard copy walks through real menus and tabs", () => {
    const texts: Array<FoundText> = scanTypeScriptRoot(
      path.join(PACKAGES_ROOT, "App/FeatureSet/AdminDashboard/src"),
    );
    const problems: Array<PathProblem> = collectPathProblems(texts, CATALOG);

    expect(formatProblems(problems)).toEqual([]);
  });

  test("English docs walk through real menus and tabs", () => {
    const problems: Array<PathProblem> = collectPathProblems(
      scanEnglishDocsTexts(),
      CATALOG,
    );

    expect(formatProblems(problems)).toEqual([]);
  });
});
