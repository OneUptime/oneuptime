import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { readRustModuleSource } from "../../Helpers/RustSource";
import AllModelTypes from "../../../Models/DatabaseModels/Index";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import { TableColumnMetadata } from "../../../Types/Database/TableColumn";
import TableColumnType from "../../../Types/Database/TableColumnType";
import {
  BULK_SWITCH_CONSEQUENCES,
  BulkSwitchConsequence,
  getBulkSwitchConsequence,
} from "../../../UI/Components/BulkUpdate/BulkSwitchConsequences";
import { DASHBOARD_LANGUAGES } from "../../Helpers/TranslatedLanguages";

/*
 * Every bulk switch says what it does to the records it turns - "A disabled
 * workflow does not run when its trigger fires" - from one catalog
 * (BulkSwitchConsequences), the way every Delete says what goes with a
 * record. A sentence there is a promise to the person about to change many
 * records at once, so:
 *
 *   - it is about a real model's real switch: a boolean column of it;
 *   - it is about the kind, so it reads the same for one row and for many;
 *   - it is a Dashboard translation key, translated in every locale;
 *   - and what it claims is held to the code that makes it true - the query
 *     that leaves a disabled record out, the refusal that turns a run away,
 *     the route that still lets a person run one by hand.
 *
 * Change one of those, and the sentence that describes it has to change too.
 */

const COMMON_ROOT: string = path.resolve(__dirname, "../../..");
const APP_ROOT: string = path.resolve(COMMON_ROOT, "..", "App");
const DASHBOARD_LOCALES: string = path.join(
  APP_ROOT,
  "FeatureSet",
  "Dashboard",
  "src",
  "Locales",
);

const LANGUAGES: Array<string> = [...DASHBOARD_LANGUAGES];

type ModelClass = { new (): BaseModel };

const modelsByTable: Map<string, ModelClass> = new Map();

for (const modelType of AllModelTypes as Array<ModelClass>) {
  const tableName: string | null = new modelType().tableName;

  if (tableName) {
    modelsByTable.set(tableName, modelType);
  }
}

interface CatalogEntry {
  tableName: string;
  column: string;
  side: "on" | "off";
  sentence: string;
}

const ENTRIES: Array<CatalogEntry> = Object.entries(
  BULK_SWITCH_CONSEQUENCES,
).flatMap(
  ([tableName, columns]: [
    string,
    Readonly<Record<string, BulkSwitchConsequence>>,
  ]) => {
    return Object.entries(columns).flatMap(
      ([column, consequence]: [string, BulkSwitchConsequence]) => {
        const entries: Array<CatalogEntry> = [];

        if (consequence.on) {
          entries.push({
            tableName,
            column,
            side: "on",
            sentence: consequence.on,
          });
        }

        if (consequence.off) {
          entries.push({
            tableName,
            column,
            side: "off",
            sentence: consequence.off,
          });
        }

        return entries;
      },
    );
  },
);

const readSource: (relativePath: string) => string = (
  relativePath: string,
): string => {
  return fs.readFileSync(path.resolve(COMMON_ROOT, "..", relativePath), "utf8");
};

const readRepoSource: (relativePath: string) => string = (
  relativePath: string,
): string => {
  const fullPath: string = path.resolve(COMMON_ROOT, "..", "..", relativePath);

  if (relativePath.startsWith("rust/")) {
    return readRustModuleSource(fullPath);
  }

  return fs.readFileSync(fullPath, "utf8");
};

describe("BulkSwitchConsequences: the catalog", () => {
  test("covers the switches the lists turn in bulk", () => {
    expect(
      ENTRIES.map((entry: CatalogEntry) => {
        return `${entry.tableName}.${entry.column}:${entry.side}`;
      }).sort(),
    ).toEqual(
      [
        "Monitor.disableActiveMonitoring:on",
        "Workflow.isEnabled:on",
        "Workflow.isEnabled:off",
        "Runbook.isEnabled:off",
        "ServiceLevelObjective.isEnabled:off",
        "IncomingCallPolicy.isEnabled:off",
        "DetectionRule.isEnabled:off",
        "SecurityPlaybook.isEnabled:off",
        "LogPipeline.isEnabled:off",
        "TracePipeline.isEnabled:off",
        "LogDropFilter.isEnabled:on",
        "LogDropFilter.isEnabled:off",
        "TraceDropFilter.isEnabled:on",
        "TraceDropFilter.isEnabled:off",
        "MonitorProbe.isEnabled:off",
        "CloudBudget.isEnabled:off",
        "StatusPageSubscriber.isUnsubscribed:on",
      ].sort(),
    );
  });

  test.each(
    ENTRIES.map((entry: CatalogEntry): [string, CatalogEntry] => {
      return [`${entry.tableName}.${entry.column}`, entry];
    }),
  )(
    "%s is a boolean column of a real model",
    (_name: string, entry: CatalogEntry) => {
      const modelType: ModelClass | undefined = modelsByTable.get(
        entry.tableName,
      );

      expect(modelType).toBeDefined();

      const metadata: TableColumnMetadata | null | undefined =
        new modelType!().getTableColumnMetadata(entry.column) as
          | TableColumnMetadata
          | null
          | undefined;

      expect(metadata?.type).toBe(TableColumnType.Boolean);
    },
  );

  test.each(
    ENTRIES.map((entry: CatalogEntry): [string, CatalogEntry] => {
      return [entry.sentence, entry];
    }),
  )(
    "%s is about the kind, as one sentence or two ending in a full stop",
    (_sentence: string, entry: CatalogEntry) => {
      expect(entry.sentence).toMatch(
        /^(A disabled |An enabled |Unsubscribed )/,
      );
      expect(entry.sentence.endsWith(".")).toBe(true);
    },
  );
});

describe("BulkSwitchConsequences: getBulkSwitchConsequence", () => {
  test("answers the sentence for the side the action writes", () => {
    expect(
      getBulkSwitchConsequence({
        tableName: "Workflow",
        column: "isEnabled",
        value: true,
      }),
    ).toBe(BULK_SWITCH_CONSEQUENCES["Workflow"]!["isEnabled"]!.on);
    expect(
      getBulkSwitchConsequence({
        tableName: "Workflow",
        column: "isEnabled",
        value: false,
      }),
    ).toBe(BULK_SWITCH_CONSEQUENCES["Workflow"]!["isEnabled"]!.off);
  });

  test("a side, a column or a kind with nothing to add says nothing", () => {
    expect(
      getBulkSwitchConsequence({
        tableName: "Runbook",
        column: "isEnabled",
        value: true,
      }),
    ).toBe("");
    expect(
      getBulkSwitchConsequence({
        tableName: "Workflow",
        column: "isArchived",
        value: true,
      }),
    ).toBe("");
    expect(
      getBulkSwitchConsequence({
        tableName: "Label",
        column: "isArchived",
        value: true,
      }),
    ).toBe("");
    expect(
      getBulkSwitchConsequence({
        tableName: null,
        column: "isEnabled",
        value: false,
      }),
    ).toBe("");
  });
});

describe("BulkSwitchConsequences: the words", () => {
  const english: Record<string, string> = JSON.parse(
    fs.readFileSync(path.join(DASHBOARD_LOCALES, "en.json"), "utf8"),
  ) as Record<string, string>;

  const locales: Record<string, Record<string, string>> = Object.fromEntries(
    LANGUAGES.map((language: string) => {
      return [
        language,
        JSON.parse(
          fs.readFileSync(
            path.join(DASHBOARD_LOCALES, `${language}.json`),
            "utf8",
          ),
        ) as Record<string, string>,
      ];
    }),
  );

  test.each(
    ENTRIES.map((entry: CatalogEntry) => {
      return [entry.sentence];
    }),
  )(
    "%s is a Dashboard key, translated in every language",
    (sentence: string) => {
      expect(english[sentence]).toBe(sentence);

      for (const language of LANGUAGES) {
        expect({ language, translated: locales[language]![sentence] }).toEqual({
          language,
          translated: expect.any(String),
        });
        expect(locales[language]![sentence]).not.toBe(sentence);
      }
    },
  );

  test("Japanese and Chinese sentences end the way those languages end one", () => {
    for (const entry of ENTRIES) {
      for (const language of ["ja", "zh-CN", "zh-TW"]) {
        expect(locales[language]![entry.sentence]!.endsWith("。")).toBe(true);
      }
    }
  });
});

describe("BulkSwitchConsequences: what the sentences claim", () => {
  test("a disabled monitor is not checked and opens nothing: Rust probe claim and monitor sweeps fetch only enabled monitors", () => {
    const probeStore: string = readRepoSource(
      "rust/crates/ou-monitor/src/probe_store.rs",
    );
    const incomingJobs: string = readRepoSource(
      "rust/crates/ou-monitor/src/incoming_jobs.rs",
    );
    const telemetryMonitor: string = readRepoSource(
      "rust/crates/ou-monitor/src/telemetry_monitor.rs",
    );

    expect(probeStore).toContain('m."disableActiveMonitoring" = false');
    expect(probeStore).toContain(
      'm."disableActiveMonitoringBecauseOfManualIncident" = false',
    );
    expect(probeStore).toContain(
      'm."disableActiveMonitoringBecauseOfScheduledMaintenanceEvent" = false',
    );
    expect(incomingJobs).toContain('AND m."disableActiveMonitoring" = false');
    expect(telemetryMonitor).toContain(
      'AND m."disableActiveMonitoring" = false',
    );
  });

  test("a disabled workflow does not run on its trigger, and a person can still run it from the Builder (a test run)", () => {
    const workflowApi: string = readRepoSource(
      "rust/crates/ou-workflow/src/api",
    );
    const workflowEngine: string = readRepoSource(
      "rust/crates/ou-workflow/src/engine",
    );

    expect(workflowApi).toContain(
      "is_test_run: !wf.is_enabled && started_by_user_id.is_some(),",
    );
    expect(workflowEngine).toContain(
      "let is_let_in = existing_log.is_some() || req.is_test_run || is_resume;",
    );
    expect(workflowEngine).toContain(
      "if cancellation.is_none() && !workflow.is_enabled && !is_let_in {",
    );
    expect(workflowEngine).toContain("WORKFLOW_TURNED_OFF_MESSAGE");
  });

  test("a disabled runbook is turned away by the Rust runbook engine", () => {
    const engine: string = readRepoSource("rust/crates/ou-runbook/src/engine");

    expect(engine).toContain("if !runbook.is_enabled {");
  });

  test("a disabled or archived SLO is not evaluated", () => {
    const evaluator: string = readRepoSource(
      "rust/crates/ou-domain-platform/src/slo_evaluator",
    );
    const dueSlos: string =
      evaluator
        .split("pub async fn evaluate_due_slos(")[1]
        ?.split("pub async fn evaluate_single_slo(")[0] || "";

    expect(dueSlos).toMatch(/COALESCE\((?:\w+\.)?"isEnabled", true\) = true/);
    expect(dueSlos).toMatch(
      /COALESCE\((?:\w+\.)?"isArchived", false\) = false/,
    );
    // Nor one turned off or archived while the sweep ran.
    expect(evaluator).toContain("if !is_enabled || is_archived {");
  });

  test("a disabled playbook runs neither by itself nor by hand: Rust starts the enabled ones and turns a run of a disabled one away", () => {
    const launches: string = readRepoSource(
      "rust/crates/ou-domain-platform/src/security_playbook_launches.rs",
    );
    const runHooks: string = readRepoSource(
      "rust/crates/ou-domain-security/src/playbook/run_hooks.rs",
    );

    expect(launches).toContain('"isEnabled" = TRUE AND "trigger" = $2');
    expect(runHooks).toContain(
      'if playbook.get("isEnabled") == Some(&json!(false)) {',
    );

    const description: string | undefined = (
      new (modelsByTable.get("SecurityPlaybook")!)().getTableColumnMetadata(
        "isEnabled",
      ) as TableColumnMetadata
    ).description;

    expect(description).toContain(
      "A disabled playbook runs neither by itself nor by hand.",
    );
  });

  test("LogPipeline, TracePipeline, LogDropFilter and TraceDropFilter: Rust ingest applies only the enabled ones and refreshes on a 60s cache TTL", () => {
    const pipelineConfig: string = readRepoSource(
      "rust/crates/ou-telemetry/src/pipeline_config.rs",
    );
    const telemetryConfig: string = readRepoSource(
      "rust/crates/ou-telemetry/src/telemetry_config.rs",
    );

    expect(pipelineConfig).toContain('AND "isEnabled" = true');
    expect(telemetryConfig).toContain(
      'Self::LogDropFilters => &["LogDropFilter"],',
    );
    expect(telemetryConfig).toContain(
      'Self::TraceDropFilters => &["TraceDropFilter"],',
    );
    expect(pipelineConfig).toContain("TelemetryConfigKind::LogDropFilters");
    expect(pipelineConfig).toContain("TelemetryConfigKind::TraceDropFilters");
    expect(telemetryConfig).toContain(
      "pub const CONFIG_CACHE_TTL: Duration = Duration::from_secs(60);",
    );
  });

  test("a disabled probe stops checking the monitor: Rust probe claim fetches only enabled MonitorProbe rows", () => {
    const probeStore: string = readRepoSource(
      "rust/crates/ou-monitor/src/probe_store.rs",
    );

    expect(probeStore).toContain('AND mp."isEnabled" = true');
  });

  test("an unsubscribed subscriber gets nothing more, and stays in the list for its Edit form", () => {
    const subscribersWorker: string = readRepoSource(
      "rust/crates/ou-workers/src/executors/status_page_subscribers/delivery.rs",
    );

    expect(subscribersWorker).toContain(
      'AND COALESCE("isUnsubscribed", FALSE) = FALSE',
    );

    const choices: string = readSource(
      "App/FeatureSet/Dashboard/src/Components/StatusPage/SubscriberFormChoices.ts",
    );

    // The Edit form's Status offers Subscribed again.
    expect(choices).toContain('Subscribed = "subscribed",');
    expect(choices).toContain('Unsubscribed = "unsubscribed",');
  });
});
