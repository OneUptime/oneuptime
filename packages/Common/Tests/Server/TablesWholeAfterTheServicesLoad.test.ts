/*
 * The services first, as a server loads them: Services/Index reaches every
 * table below from inside the services' import cycle, while the modules the
 * tables name are still loading. This import stays first.
 */
import Services from "../../Server/Services/Index";
import { Service as CloudCostGroupService } from "../../Server/Services/CloudCostGroupService";
import {
  ActiveMonitoringMeteredPlan,
  LogDataIngestMeteredPlan,
  MeteredPlanUtil,
  MetricsDataIngestMeteredPlan,
  ProfilesDataIngestMeteredPlan,
  SecurityEventsDataIngestMeteredPlan,
  SessionReplayDataIngestMeteredPlan,
  TracesDataIngestMetredPlan,
  WatchedTableMeteredPlan,
} from "../../Server/Types/Billing/MeteredPlan/AllMeteredPlans";
import ServerMeteredPlan from "../../Server/Types/Billing/MeteredPlan/ServerMeteredPlan";
import { AFFECTED_RESOURCES_ARGUMENT_NAME } from "../../Server/Utils/AI/Toolbox/AffectedResourcesArgument";
import AIToolbox from "../../Server/Utils/AI/Toolbox/Index";
import { getSetupTools } from "../../Server/Utils/AI/Toolbox/SetupTools";
import { SETUP_PLAN_ORDER } from "../../Server/Utils/AI/Toolbox/SetupPlanOrder";
import { ObservabilityTool } from "../../Server/Utils/AI/Toolbox/ToolTypes";
import { CODE_HOST_REPOSITORY_SELECT } from "../../Server/Utils/CodeRepository/CodeHost/CodeHostRepositorySelect";
import { LINKED_FIX_SELECT } from "../../Server/Utils/DataSecurity/DataSecurityLinkedFixes";
import { FEED_NOBODY_NAMED } from "../../Server/Utils/Feed/FeedPersonNameRule";
import { ON_CALL_CHAT_NOBODY_NAMED } from "../../Server/Utils/OnCall/OnCallChatByWorkspace";
import { getAddressBlockSources } from "../../Server/Utils/SecurityCase/StepChecks/Evidence/AddressBlocks";
import { getStepChecks } from "../../Server/Utils/SecurityCase/StepChecks/StepCheckRegistry";
import { INVITATION_SSO_SIGN_IN_EXPIRY_IN_DAYS } from "../../Server/Utils/TeamMember/InvitationSsoSignInLink";
import { REGISTRATION_TOKEN_EXPIRY_IN_DAYS } from "../../Server/Utils/UserRegistrationTokenExpiry";
import { WorkspacePageTargetKind } from "../../Server/Utils/Workspace/WorkspacePage";
import { WorkspacePageTargetKind as WorkspacePageTargetKindItself } from "../../Server/Utils/Workspace/WorkspacePageTargetKind";
import FilterGroups from "../../Types/BaseDatabase/FilterGroups";
import Includes from "../../Types/BaseDatabase/Includes";
import {
  CloudCostRuleField,
  CloudCostRuleOperator,
} from "../../Types/Cloud/CloudCostRules";
import ProductType from "../../Types/MeteredPlan/ProductType";
import { describe, expect, test } from "@jest/globals";

/*
 * EVERY TABLE THE SERVICES' CYCLE READS AS IT LOADS IS WHOLE AFTER A
 * SERVER'S LOAD ORDER (#11566).
 *
 * RuleRunRegistry built its table as its module loaded, while services it
 * named were still loading, and 26 rule types held no service for the life
 * of the process (cbf7606f45f; RuleRunRegistryLoadOrder checks it). The
 * same audit found a dozen more tables and constants read the same way,
 * each now made on first use or taken from a file of its own outside the
 * cycle. ModuleLoadReadsGuard fails on any such read, in any load order;
 * this loads the server as a server does and checks each one holds what it
 * names - no undefined.
 */

const SOME_ID: string = "6f1c2b8e-1d2a-4c3b-9e4f-5a6b7c8d9e0f";

describe("the tables the services' cycle reads, after the services load", () => {
  test("are loaded the way a server loads them: after every service", () => {
    expect(Services.length).toBeGreaterThan(500);
  });

  test("OneUptime AI's tools: every one there, each by a name of its own", () => {
    const tools: Array<ObservabilityTool> = AIToolbox.getTools();
    const names: Array<string> = tools.map(
      (tool: ObservabilityTool): string => {
        return tool.name;
      },
    );

    expect(tools.length).toBeGreaterThan(100);
    expect(
      tools.filter((tool: ObservabilityTool | undefined): boolean => {
        return !tool;
      }),
    ).toEqual([]);
    expect(new Set(names).size).toBe(names.length);
    expect(AIToolbox.getToolByName("create_alert")).toBeDefined();
  });

  test("every tool that asks for permissions names them, and every linking tool takes the affected resources", () => {
    for (const tool of AIToolbox.getTools()) {
      expect({
        tool: tool.name,
        permissions: Array.isArray(tool.requiredPermissions),
      }).toEqual({ tool: tool.name, permissions: true });

      const properties: Record<string, unknown> =
        ((tool.inputSchema as Record<string, unknown>)["properties"] as
          | Record<string, unknown>
          | undefined) || {};

      expect(Object.keys(properties)).not.toContain("undefined");
    }

    for (const name of [
      "create_alert",
      "create_incident",
      "add_alert_affected_resources",
      "add_incident_affected_resources",
    ]) {
      const tool: ObservabilityTool | undefined = AIToolbox.getToolByName(name);
      const properties: Record<string, unknown> = (
        tool?.inputSchema as Record<string, unknown>
      )["properties"] as Record<string, unknown>;

      expect({
        name,
        argument: (
          properties[AFFECTED_RESOURCES_ARGUMENT_NAME] as
            | Record<string, unknown>
            | undefined
        )?.["type"],
      }).toEqual({ name, argument: "array" });
    }
  });

  test("the setup actions: each in its place in a plan", () => {
    expect(
      getSetupTools().map((tool: ObservabilityTool): number | undefined => {
        return tool.setupAction?.planOrder;
      }),
    ).toEqual([
      SETUP_PLAN_ORDER.invitation,
      SETUP_PLAN_ORDER.paging,
      SETUP_PLAN_ORDER.onCallPolicyPeople,
      SETUP_PLAN_ORDER.setupHealthFix,
      SETUP_PLAN_ORDER.howToReachMe,
      SETUP_PLAN_ORDER.websiteMonitoring,
      SETUP_PLAN_ORDER.monitor,
      SETUP_PLAN_ORDER.serviceMonitor,
      SETUP_PLAN_ORDER.slo,
      SETUP_PLAN_ORDER.statusPage,
      SETUP_PLAN_ORDER.statusPageMonitors,
    ]);
  });

  test("a cost group's rules: each record they name, with the service that reads it", () => {
    const fields: Array<CloudCostRuleField> = [
      CloudCostRuleField.Account,
      CloudCostRuleField.OwnerTeam,
      CloudCostRuleField.Label,
      CloudCostRuleField.Environment,
      CloudCostRuleField.App,
      CloudCostRuleField.KubernetesCluster,
    ];
    const references: Array<{ modelName: string; service: unknown }> =
      CloudCostGroupService.getRuleReferences([
        {
          conditions: fields.map(
            (
              field: CloudCostRuleField,
            ): { field: string; operator: string; values: Array<string> } => {
              return {
                field,
                operator: CloudCostRuleOperator.Is,
                values: [SOME_ID],
              };
            },
          ),
        },
      ]);

    expect(references).toHaveLength(fields.length);

    for (const reference of references) {
      expect({
        modelName: reference.modelName,
        reads: typeof (reference.service as { findBy?: unknown }).findBy,
      }).toEqual({ modelName: reference.modelName, reads: "function" });
    }
  });

  test("a security case's step checks and the sources of address blocks", () => {
    expect(getStepChecks()).toHaveLength(13);

    for (const check of getStepChecks()) {
      expect(typeof check?.kind).toBe("string");
    }

    expect(getAddressBlockSources()).toHaveLength(2);

    for (const source of getAddressBlockSources()) {
      expect(typeof source?.readBlocks).toBe("function");
    }
  });

  test("the metered plans: each one, by its name and by its product", () => {
    const named: Array<[ServerMeteredPlan, ProductType]> = [
      [ActiveMonitoringMeteredPlan, ProductType.ActiveMonitoring],
      [WatchedTableMeteredPlan, ProductType.WatchedTables],
      [LogDataIngestMeteredPlan, ProductType.Logs],
      [MetricsDataIngestMeteredPlan, ProductType.Metrics],
      [TracesDataIngestMetredPlan, ProductType.Traces],
      [ProfilesDataIngestMeteredPlan, ProductType.Profiles],
      [SessionReplayDataIngestMeteredPlan, ProductType.SessionReplay],
      [SecurityEventsDataIngestMeteredPlan, ProductType.SecurityEvents],
    ];

    expect(MeteredPlanUtil.getAllMeteredPlans()).toEqual(
      named.map(
        ([plan]: [ServerMeteredPlan, ProductType]): ServerMeteredPlan => {
          return plan;
        },
      ),
    );

    for (const [plan, productType] of named) {
      expect(plan).toBeInstanceOf(ServerMeteredPlan);
      expect(plan.getProductType()).toBe(productType);
      expect(MeteredPlanUtil.getMeteredPlanByProductType(productType)).toBe(
        plan,
      );
    }
  });

  test("the constants copied as modules load: each the value of its own file", () => {
    expect(LINKED_FIX_SELECT.codeRepository).toEqual(
      CODE_HOST_REPOSITORY_SELECT,
    );
    expect(ON_CALL_CHAT_NOBODY_NAMED).toBe(FEED_NOBODY_NAMED);
    expect(INVITATION_SSO_SIGN_IN_EXPIRY_IN_DAYS).toBe(
      REGISTRATION_TOKEN_EXPIRY_IN_DAYS,
    );
    expect(WorkspacePageTargetKind).toBe(WorkspacePageTargetKindItself);
    expect(WorkspacePageTargetKind.Schedule).toBe("schedule");
  });

  test("a filter group compares a column with Includes", () => {
    const groups: FilterGroups = new FilterGroups({
      groups: [{ title: new Includes(["Checkout", "Payments"]) }],
    });

    expect(groups.groups).toHaveLength(1);
  });
});
