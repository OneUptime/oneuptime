import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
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

/*
 * The due rows the probes' claim reads (MonitorProbeService.getClaimableSql,
 * its "dueRows"), once they are checked to be the only rows it reads: every
 * read of the claim - one, or two with a synthetic limit (#12299) - selects
 * them, and nothing else in it reads the monitor probes.
 */
function claimDueRowsSource(monitorProbeService: string): string {
  const start: number = monitorProbeService.indexOf(
    "public static getClaimableSql(",
  );
  expect(start).toBeGreaterThan(-1);

  const claimableSql: string = monitorProbeService.slice(
    start,
    monitorProbeService.indexOf("\n  }\n", start),
  );
  const reads: Array<string> = claimableSql.split("SELECT ${columns}").slice(1);

  expect(reads.length).toBeGreaterThan(0);

  for (const read of reads) {
    expect(read.trimStart().startsWith("${dueRows}")).toBe(true);
  }

  expect(claimableSql.split('FROM "MonitorProbe"')).toHaveLength(2);

  const dueRowsStart: number = claimableSql.indexOf(
    "const dueRows: string = `",
  );
  expect(dueRowsStart).toBeGreaterThan(-1);

  return claimableSql.slice(
    dueRowsStart,
    claimableSql.indexOf("`;", dueRowsStart),
  );
}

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
  test("a disabled monitor is not checked and opens nothing: probes fetch only enabled monitors, and results for a disabled one are refused", () => {
    const monitorService: string = readSource(
      "Common/Server/Services/MonitorService.ts",
    );

    expect(monitorService).toContain(
      "disableActiveMonitoring: false, // do not fetch if disabled is true.",
    );
    /*
     * The probes' claim hands out only monitor probes its one rule says may
     * be probed (MonitorProbeService.getProbeableSql), and every pause flag
     * is in it.
     */
    const monitorProbeService: string = readSource(
      "Common/Server/Services/MonitorProbeService.ts",
    );
    expect(monitorProbeService).toContain("WITH ${Service.getClaimableSql({");
    expect(claimDueRowsSource(monitorProbeService)).toContain(
      'AND ${Service.getProbeableSql("$4")}',
    );
    expect(monitorProbeService).toContain(
      '`m."disableActiveMonitoring" = false`,',
    );
    expect(
      readSource("Common/Server/Utils/Monitor/MonitorResource.ts"),
    ).toContain(
      "throw new BadDataException(ExceptionMessages.MonitorDisabled);",
    );
  });

  test("a monitor disabled resolves its open incidents and alerts set to auto-resolve: the update hook hands every monitor it turns off to MonitorTurnedOff, which keeps only those", () => {
    const monitorService: string = readSource(
      "Common/Server/Services/MonitorService.ts",
    );

    // The monitors the update turns off are found before it is saved...
    expect(monitorService).toContain(
      "} = await this.findMonitorIdsSwitched(updateBy);",
    );
    expect(monitorService).toContain(
      "carryForward.monitorIdsTurnedOff = switched.monitorIdsTurnedOff;",
    );
    // ...and each one's incidents and alerts resolved after.
    expect(monitorService).toContain(
      "await MonitorTurnedOff.resolveWhatItWouldHaveResolved({",
    );

    const turnedOff: string = readSource(
      "Common/Server/Utils/Monitor/MonitorTurnedOff.ts",
    );

    // Only what auto-resolve would have resolved: the monitor's own rule.
    expect(turnedOff).toContain(
      "return MonitorIncident.isAutoResolveConfiguredForIncident({",
    );
    expect(turnedOff).toContain(
      "return MonitorAlert.isAutoResolveConfiguredForAlert({",
    );
  });

  test("a disabled workflow does not run on its trigger, and a person can still run it from the Builder (a test run)", () => {
    const queue: string = readSource(
      "App/FeatureSet/Workflow/Services/QueueWorkflow.ts",
    );

    expect(queue).toContain(
      "if (!workflow.isEnabled && !startedByUserId) {\n      throw new BadDataException(WORKFLOW_TURNED_OFF_MESSAGE);",
    );
    expect(queue).toContain("const isTestRun: boolean = !workflow.isEnabled;");
  });

  test("a disabled runbook is turned away by the one way every run starts", () => {
    const starter: string = readSource(
      "Common/Server/Utils/Runbook/RunbookStarter.ts",
    );

    expect(starter).toContain("THE ONE WAY A RUNBOOK RUN STARTS.");
    expect(starter).toContain(
      "if (runbook.isEnabled === false) {\n      return { isStarted: false, refusal: RunbookStartRefusal.TurnedOff };",
    );
  });

  test("a disabled SLO is not evaluated", () => {
    expect(
      readSource("App/FeatureSet/Workers/Jobs/Slo/EvaluateSlos.ts"),
    ).toContain(
      "return current.isEnabled === true && current.isArchived === false;",
    );
  });

  test("a disabled incoming call policy hangs up with a message and pages nobody", () => {
    const incomingCall: string = readSource(
      "App/FeatureSet/Notification/API/IncomingCall.ts",
    );
    const branch: string =
      incomingCall
        .split("if (!policy.isEnabled) {")[1]
        ?.split("return res.send(twiml);")[0] || "";

    expect(branch).toContain("IncomingCallStatusMessage.PolicyDisabled");
    expect(branch).toContain("provider.generateHangupResponse(");
  });

  test("a disabled detection rule is left out of every evaluation", () => {
    const evaluator: string = readSource(
      "Common/Server/Utils/SecurityEvent/DetectionRuleEvaluator.ts",
    );

    const reads: string = readSource(
      "Common/Server/Utils/SecurityEvent/SecurityProjectReads.ts",
    );

    /*
     * The cron's read, one statement since #12148: the projects with an
     * enabled rule on an interval that is due.
     */
    expect(evaluator).toContain(
      "const statement: SecurityProjectsStatement = buildDueRuleProjectsStatement(",
    );
    expect(reads).toContain(
      'SELECT DISTINCT "projectId" FROM "DetectionRule"\nWHERE ${getDueRuleCondition()}',
    );

    // A project's turn: its enabled rules on an interval that are due, by the same condition (#12382).
    expect(evaluator).toContain(
      "buildDueRulesOfProjectStatement(projectId, now)",
    );
    expect(reads).toContain(
      'WHERE "projectId" = $4 AND ${getDueRuleCondition()}',
    );

    // The condition both share: enabled, on an interval, not deleted.
    expect(reads).toContain(
      'return `"isEnabled" = true AND "isRealTime" = false AND "deletedAt" IS NULL',
    );

    // A real-time rule: the screen reads enabled ones only, and a job for one turned off since does nothing.
    expect(
      readSource(
        "Common/Server/Utils/SecurityEvent/RealTime/RealTimeDetections.ts",
      ),
    ).toContain(
      "query: {\n        projectId,\n        isEnabled: true,\n        isRealTime: true,\n      },",
    );
    expect(
      readSource(
        "Common/Server/Utils/SecurityEvent/RealTime/RealTimeDetectionJob.ts",
      ),
    ).toContain(
      "if (!rule || rule.isEnabled === false || rule.isRealTime !== true) {",
    );
  });

  test("a disabled playbook does not run on its own, and runs by hand from a case", () => {
    const description: string | undefined = (
      new (modelsByTable.get("SecurityPlaybook")!)().getTableColumnMetadata(
        "isEnabled",
      ) as TableColumnMetadata
    ).description;

    expect(description).toContain(
      "A disabled playbook can still be run by hand from a case.",
    );
  });

  test.each([
    ["LogPipeline", "App/FeatureSet/Telemetry/Services/LogPipelineService.ts"],
    [
      "TracePipeline",
      "App/FeatureSet/Telemetry/Services/TracePipelineService.ts",
    ],
    [
      "LogDropFilter",
      "App/FeatureSet/Telemetry/Services/LogDropFilterService.ts",
    ],
    [
      "TraceDropFilter",
      "App/FeatureSet/Telemetry/Services/TraceDropFilterService.ts",
    ],
  ])(
    "%s: ingest applies only the enabled ones",
    (_tableName: string, service: string) => {
      expect(readSource(service)).toContain("isEnabled: true,");
    },
  );

  test.each([
    [
      "LogDropFilter",
      "App/FeatureSet/Telemetry/Services/LogDropFilterService.ts",
    ],
    [
      "TraceDropFilter",
      "App/FeatureSet/Telemetry/Services/TraceDropFilterService.ts",
    ],
  ])(
    "%s: an enabled filter drops what it matches within a minute - every server is told of the write within seconds, and reads the filters again every 60 seconds while it cannot be (#12534)",
    (_tableName: string, service: string) => {
      expect(readSource(service)).toContain(
        "const CACHE_TTL_MS: number = 60 * 1000; // 60 seconds",
      );
      expect(readSource(service)).toMatch(
        /TelemetryConfigKind\.(Log|Trace)DropFilters/,
      );
    },
  );

  test("a disabled probe stops checking the monitor: a probe fetches only the rows enabled for it", () => {
    // The rows the claim's one statement takes (#10819).
    expect(
      claimDueRowsSource(
        readSource("Common/Server/Services/MonitorProbeService.ts"),
      ),
    ).toContain(
      'WHERE mp."probeId" = $1\n            AND mp."isEnabled" = true\n            AND mp."nextPingAt" <= $2\n            AND ${Service.getProbeableSql("$4")}',
    );
  });

  test("an unsubscribed subscriber gets nothing more, and stays in the list for its Edit form", () => {
    expect(
      readSource("Common/Server/Services/StatusPageSubscriberService.ts"),
    ).toContain("statusPageId: statusPageId,\n        isUnsubscribed: false,");

    const choices: string = readSource(
      "App/FeatureSet/Dashboard/src/Components/StatusPage/SubscriberFormChoices.ts",
    );

    // The Edit form's Status offers Subscribed again.
    expect(choices).toContain('Subscribed = "subscribed",');
    expect(choices).toContain('Unsubscribed = "unsubscribed",');
  });

  test("a disabled cloud budget is not checked: the checks after a read of the costs and every hour read enabled budgets only", () => {
    const evaluator: string = readSource(
      "Common/Server/Utils/CloudConnection/CloudBudgetEvaluator.ts",
    );

    // After a read of a project's costs, and the hourly worker.
    expect(evaluator).toContain("query: { projectId, isEnabled: true },");
    expect(evaluator).toContain("query: { isEnabled: true },");
    // One turned off between the read and its check raises nothing.
    expect(evaluator).toContain(
      "if (decision.raise.length > 0 && budget.isEnabled !== false) {",
    );
  });
});
