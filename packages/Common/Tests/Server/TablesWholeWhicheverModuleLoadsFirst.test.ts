import path from "path";
import { describe, expect, jest, test } from "@jest/globals";

/*
 * WHICHEVER MODULE LOADS FIRST, THE TABLES IT USED TO EMPTY ARE WHOLE
 * (#11566).
 *
 * The audit of #11566 named, for each table and constant the services'
 * cycle read as it loaded, a module that, loaded first, left it empty or
 * kept it from loading at all: AlertWriteTools emptied four of OneUptime
 * AI's tools, CloudAccountService a cost group's references, the link
 * helpers the incident and alert tools' affected resources argument; a
 * telemetry plan's class loaded first threw in AllMeteredPlans ("not a
 * constructor"), SetupPlan in the setup actions, a step check in the list
 * of them. Each is made on first use now, or read from a file of its own.
 *
 * Each test loads its first module into a module registry of its own
 * (jest.isolateModules), as a process that loads nothing else first would,
 * and then the table. ModuleLoadReadsGuard fails on such a read in any
 * order; this runs the orders the audit found.
 */

const COMMON_ROOT: string = path.resolve(__dirname, "..", "..");

// A fresh registry loads the services' whole import graph, a few thousand files.
const LOAD_TIMEOUT_IN_MS: number = 240000;

const SOME_ID: string = "6f1c2b8e-1d2a-4c3b-9e4f-5a6b7c8d9e0f";

type Load = (file: string) => Record<string, unknown>;

interface Tool {
  name: string;
  inputSchema: { properties?: Record<string, { type?: string }> };
  setupAction?: { planOrder: number } | undefined;
}

interface FirstModule {
  first: string;
  what: string;
  check: (load: Load) => void;
}

const FIRST_MODULES: ReadonlyArray<FirstModule> = [
  {
    first: "Server/Utils/AI/Toolbox/AlertWriteTools",
    what: "OneUptime AI's tools, its four alert actions among them",
    check: (load: Load): void => {
      const toolbox: { getTools: () => Array<Tool | undefined> } = load(
        "Server/Utils/AI/Toolbox/Index",
      )["default"] as { getTools: () => Array<Tool | undefined> };
      const tools: Array<Tool | undefined> = toolbox.getTools();

      expect(tools.length).toBeGreaterThan(100);
      expect(
        tools.filter((tool: Tool | undefined): boolean => {
          return !tool;
        }),
      ).toEqual([]);
      expect(
        tools.map((tool: Tool | undefined): string | undefined => {
          return tool?.name;
        }),
      ).toEqual(
        expect.arrayContaining([
          "create_alert",
          "acknowledge_alert",
          "resolve_alert",
          "add_alert_affected_resources",
        ]),
      );
    },
  },
  {
    first: "Server/Services/CloudAccountService",
    what: "a cost group's references: each with the service that reads it",
    check: (load: Load): void => {
      const groups: {
        getRuleReferences: (value: unknown) => Array<{ service: unknown }>;
      } = load("Server/Services/CloudCostGroupService")["Service"] as {
        getRuleReferences: (value: unknown) => Array<{ service: unknown }>;
      };
      const references: Array<{ service: unknown }> = groups.getRuleReferences([
        {
          conditions: [
            "account",
            "ownerTeam",
            "label",
            "kubernetesCluster",
          ].map(
            (
              field: string,
            ): { field: string; operator: string; values: Array<string> } => {
              return { field, operator: "is", values: [SOME_ID] };
            },
          ),
        },
      ]);

      expect(references).toHaveLength(4);

      for (const reference of references) {
        expect(typeof (reference.service as { findBy?: unknown }).findBy).toBe(
          "function",
        );
      }
    },
  },
  {
    first: "Server/Utils/AI/Toolbox/AffectedResourceLinks",
    what: "the incident and alert tools' affected resources argument",
    check: (load: Load): void => {
      for (const [file, toolName] of [
        ["Server/Utils/AI/Toolbox/AlertWriteTools", "CreateAlertTool"],
        ["Server/Utils/AI/Toolbox/IncidentWriteTools", "CreateIncidentTool"],
      ] as const) {
        const tool: Tool = load(file)[toolName] as Tool;
        const properties: Record<string, { type?: string }> =
          tool.inputSchema.properties || {};

        expect(properties["affectedResources"]?.type).toBe("array");
        expect(Object.keys(properties)).not.toContain("undefined");
      }
    },
  },
  {
    first: "Server/Types/Billing/MeteredPlan/TelemetryMeteredPlan",
    what: "the metered plans, where `new` of a class still loading threw",
    check: (load: Load): void => {
      const plans: Record<string, unknown> = load(
        "Server/Types/Billing/MeteredPlan/AllMeteredPlans",
      );
      const util: { getAllMeteredPlans: () => Array<unknown> } = plans[
        "MeteredPlanUtil"
      ] as { getAllMeteredPlans: () => Array<unknown> };

      expect(util.getAllMeteredPlans()).toHaveLength(8);
      expect(util.getAllMeteredPlans().every(Boolean)).toBe(true);
      expect(plans["LogDataIngestMeteredPlan"]).toBeDefined();
    },
  },
  {
    first: "Server/Utils/AI/Toolbox/SetupPlan",
    what: "the setup actions, each in its place in a plan",
    check: (load: Load): void => {
      const setupTools: { getSetupTools: () => Array<Tool> } = load(
        "Server/Utils/AI/Toolbox/SetupTools",
      ) as unknown as { getSetupTools: () => Array<Tool> };

      expect(
        setupTools.getSetupTools().map((tool: Tool): number | undefined => {
          return tool.setupAction?.planOrder;
        }),
      ).toEqual([5, 10, 12, 14, 15, 20, 22, 25, 28, 30, 40]);
    },
  },
  {
    first: "Server/Utils/SecurityCase/StepChecks/BlockAddressStepCheck",
    what: "a security case's step checks",
    check: (load: Load): void => {
      const registry: {
        getStepChecks: () => Array<{ kind: string } | undefined>;
      } = load(
        "Server/Utils/SecurityCase/StepChecks/StepCheckRegistry",
      ) as unknown as {
        getStepChecks: () => Array<{ kind: string } | undefined>;
      };

      expect(registry.getStepChecks()).toHaveLength(13);

      for (const check of registry.getStepChecks()) {
        expect(typeof check?.kind).toBe("string");
      }
    },
  },
];

describe("the tables load whole whichever module loads first", () => {
  for (const { first, what, check } of FIRST_MODULES) {
    test(
      `${path.basename(first)} first: ${what}`,
      () => {
        jest.isolateModules(() => {
          const load: Load = (file: string): Record<string, unknown> => {
            return jest.requireActual(path.join(COMMON_ROOT, file)) as Record<
              string,
              unknown
            >;
          };

          expect(() => {
            load(first);
          }).not.toThrow();

          check(load);
        });
      },
      LOAD_TIMEOUT_IN_MS,
    );
  }
});
