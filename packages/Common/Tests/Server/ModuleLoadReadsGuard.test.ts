import { beforeAll, describe, expect, test } from "@jest/globals";
import ModuleLoadReads, {
  LoadTimeRead,
  LoadTimeReadKind,
  LoadTimeReadsScan,
  describeLoadTimeRead,
  moduleFilesOf,
} from "./TestingUtils/ModuleLoadReads";

/*
 * NO MODULE OF COMMON READS, AS IT LOADS, A MODULE OF ITS OWN IMPORT CYCLE
 * (#11566).
 *
 * The services import each other, and so do most of the server's utilities
 * through them: one cycle of over a thousand modules. A module of it that
 * reads another as it loads - a table of services, a tool list, a constant
 * copied from a module that reads the services - reads undefined whenever
 * that other module happens to be loading first: in a test that imports it
 * first, from another entry point, or after a new import anywhere changes
 * the order. RuleRunRegistry did, once OneUptime AI's toolbox was reached
 * from inside the cycle (f83acfe6b78): 26 rule types held no service, and
 * their Run now failed with "Cannot read properties of undefined (reading
 * 'findBy')" (cbf7606f45f). The audit of #11566 found the same in a dozen
 * more places, each whole in today's load order and empty in another.
 *
 * This guard reads every module a server loads of Common as the servers
 * compile it (Tests/Server/TestingUtils/ModuleLoadReads says how), and fails
 * on each read, in code that runs as a module loads, of an import from the
 * module's own cycle. What to do instead:
 *
 *   - a table of services, tools or classes: make it on first use - a
 *     function that builds it (RuleRunRegistry.getDefinition, AIToolbox
 *     .getTools) or getters (MonitorStepsProjectValidator,
 *     CloudCostGroupService's field references);
 *   - a constant: put it in a file of its own that imports nothing of the
 *     cycle (SetupPlanOrder, AffectedResourcesArgument), and import it from
 *     there - or read it where it is used, not copied as the module loads.
 *
 * The suite below the guard runs it on each place #11566 fixed, as it read
 * before, and on the rules it reads by.
 */

// The modules a server loads of Common, read and parsed: several seconds.
const SCAN_TIMEOUT_IN_MS: number = 300000;

// A read, as these tests name it.
interface ReadSeen {
  file: string;
  name: string;
  kind: LoadTimeReadKind;
}

function seen(reads: ReadonlyArray<LoadTimeRead>): Array<ReadSeen> {
  return reads.map((read: LoadTimeRead): ReadSeen => {
    return { file: read.file, name: read.name, kind: read.kind };
  });
}

let common: ModuleLoadReads;
let scan: LoadTimeReadsScan;

beforeAll(() => {
  common = ModuleLoadReads.ofCommon();
  scan = common.scan();
}, SCAN_TIMEOUT_IN_MS);

describe("no module of Common reads, as it loads, a module of its own import cycle", () => {
  test("reads the modules a server loads, and finds the services' cycle among them", () => {
    expect(common.getModuleCount()).toBeGreaterThan(5000);

    const servicesCycle: ReadonlyArray<string> = scan.getCycle(
      "Server/Services/UserService.ts",
    );

    expect(servicesCycle.length).toBeGreaterThan(500);
    expect(servicesCycle).toEqual(
      expect.arrayContaining([
        "Server/Services/AlertService.ts",
        "Server/Services/CloudCostGroupService.ts",
        "Server/Utils/AI/Toolbox/Index.ts",
        "Server/Utils/Rules/RuleRun/RuleRunRegistry.ts",
        "Server/Utils/SecurityCase/StepChecks/StepCheckRegistry.ts",
        "Server/Types/Billing/MeteredPlan/AllMeteredPlans.ts",
      ]),
    );
    // What the tables now read from: files of their own, outside it.
    expect(servicesCycle).not.toContain(
      "Server/Utils/AI/Toolbox/SetupPlanOrder.ts",
    );
    expect(scan.getCycle("Server/Utils/AI/Toolbox/SetupPlanOrder.ts")).toEqual([
      "Server/Utils/AI/Toolbox/SetupPlanOrder.ts",
    ]);
  });

  test("finds none", () => {
    expect(scan.reads.map(describeLoadTimeRead)).toEqual([]);
  });
});

/*
 * Each place #11566 fixed, as the module read it before: the guard flags
 * each. The modules are put in place of the real files, so they are read
 * with the rest of Common, in the cycle they were in.
 */
interface BeforeTheFix {
  // What read what, before.
  name: string;
  modules: Record<string, string>;
  expected: Array<ReadSeen>;
  // Names those modules read as they load that are whole all the same.
  wholeAnyway?: Array<string> | undefined;
}

const BEFORE_THE_FIXES: Array<BeforeTheFix> = [
  {
    name: "RuleRunRegistry's table, before cbf7606f45f",
    modules: {
      "Server/Utils/Rules/RuleRun/RuleRunRegistry.ts": [
        'import Alert from "../../../../Models/DatabaseModels/Alert";',
        'import AlertLabelRule from "../../../../Models/DatabaseModels/AlertLabelRule";',
        'import AlertLabelRuleEngineService from "../../../Services/AlertLabelRuleEngineService";',
        'import AlertLabelRuleService from "../../../Services/AlertLabelRuleService";',
        'import AlertService from "../../../Services/AlertService";',
        'import { RuleRunType } from "../../../../Types/Rules/RuleRun";',
        "function defineRuleRun<T>(definition: T): T {",
        "  return definition;",
        "}",
        "const RULE_RUN_DEFINITIONS = {",
        "  [RuleRunType.AlertLabelRule]: defineRuleRun({",
        "    ruleModelType: AlertLabelRule,",
        "    resourceModelType: Alert,",
        "    ruleService: AlertLabelRuleService,",
        "    resourceService: AlertService,",
        "    engine: AlertLabelRuleEngineService,",
        "  }),",
        "};",
        "export default class RuleRunRegistry {",
        "  public static getDefinition(ruleType: RuleRunType): unknown {",
        "    return (RULE_RUN_DEFINITIONS as Record<string, unknown>)[ruleType] || null;",
        "  }",
        "}",
      ].join("\n"),
    },
    // The resource's service and the engine: what the 26 rule types lacked.
    expected: [
      {
        file: "Server/Utils/Rules/RuleRun/RuleRunRegistry.ts",
        name: "AlertService",
        kind: "captured",
      },
      {
        file: "Server/Utils/Rules/RuleRun/RuleRunRegistry.ts",
        name: "AlertLabelRuleEngineService",
        kind: "captured",
      },
    ],
    // The rule's own service imports nothing that leads back: whole then too.
    wholeAnyway: ["AlertLabelRuleService", "Alert", "AlertLabelRule"],
  },
  {
    name: "AIToolbox's tools, a list made as the toolbox loaded",
    modules: {
      "Server/Utils/AI/Toolbox/Index.ts": [
        'import { LookupContextTool } from "./ContextTools";',
        'import { QueryIncidentsTool } from "./IncidentTools";',
        'import { AcknowledgeAlertTool, CreateAlertTool } from "./AlertWriteTools";',
        'import { ObservabilityTool } from "./ToolTypes";',
        "export default class AIToolbox {",
        "  private static readonly tools: Array<ObservabilityTool> = [",
        "    LookupContextTool,",
        "    QueryIncidentsTool,",
        "    CreateAlertTool,",
        "    AcknowledgeAlertTool,",
        "  ];",
        "  public static getTools(): Array<ObservabilityTool> {",
        "    return this.tools;",
        "  }",
        "}",
      ].join("\n"),
    },
    expected: [
      "LookupContextTool",
      "QueryIncidentsTool",
      "CreateAlertTool",
      "AcknowledgeAlertTool",
    ].map((name: string): ReadSeen => {
      return {
        file: "Server/Utils/AI/Toolbox/Index.ts",
        name,
        kind: "captured",
      };
    }),
  },
  {
    name: "SetupTools' list of the setup actions of their own files",
    modules: {
      "Server/Utils/AI/Toolbox/SetupTools.ts": [
        'import { InvitePeopleTool } from "./SetupInviteTools";',
        'import { SetHowToReachMeTool } from "./SetupLadderTools";',
        'import { SetUpServiceMonitorTool } from "./SetupServiceMonitorTools";',
        'import { ObservabilityTool } from "./ToolTypes";',
        "export const SETUP_TOOLS: ReadonlyArray<ObservabilityTool> = [",
        "  InvitePeopleTool,",
        "  SetHowToReachMeTool,",
        "  SetUpServiceMonitorTool,",
        "];",
      ].join("\n"),
    },
    expected: [
      "InvitePeopleTool",
      "SetHowToReachMeTool",
      "SetUpServiceMonitorTool",
    ].map((name: string): ReadSeen => {
      return {
        file: "Server/Utils/AI/Toolbox/SetupTools.ts",
        name,
        kind: "captured",
      };
    }),
  },
  {
    name: "a setup action's place in a plan, read from SetupPlan",
    modules: {
      "Server/Utils/AI/Toolbox/SetupInviteTools.ts": [
        'import { SETUP_PLAN_ORDER } from "./SetupPlan";',
        'import { ObservabilityTool } from "./ToolTypes";',
        "export const InvitePeopleTool: ObservabilityTool = {",
        '  name: "invite_people",',
        "  setupAction: { planOrder: SETUP_PLAN_ORDER.invitation },",
        "} as unknown as ObservabilityTool;",
      ].join("\n"),
    },
    expected: [
      {
        file: "Server/Utils/AI/Toolbox/SetupInviteTools.ts",
        name: "SETUP_PLAN_ORDER",
        kind: "member",
      },
    ],
  },
  {
    name: "CloudCostGroupService's field references",
    modules: {
      "Server/Services/CloudCostGroupService.ts": [
        'import CloudAccountService from "./CloudAccountService";',
        'import TeamService from "./TeamService";',
        "const FIELD_REFERENCES = [",
        '  { field: "account", service: CloudAccountService },',
        '  { field: "team", service: TeamService },',
        "];",
        "export default FIELD_REFERENCES;",
      ].join("\n"),
    },
    expected: [
      {
        file: "Server/Services/CloudCostGroupService.ts",
        name: "CloudAccountService",
        kind: "captured",
      },
      {
        file: "Server/Services/CloudCostGroupService.ts",
        name: "TeamService",
        kind: "captured",
      },
    ],
  },
  {
    name: "the security case's step checks",
    modules: {
      "Server/Utils/SecurityCase/StepChecks/StepCheckRegistry.ts": [
        'import BlockAddressStepCheck from "./BlockAddressStepCheck";',
        'import RequestsStepCheck from "./RequestsStepCheck";',
        'import { StepCheck } from "./StepCheck";',
        "export const STEP_CHECKS: ReadonlyArray<StepCheck> = [",
        "  BlockAddressStepCheck,",
        "  RequestsStepCheck,",
        "];",
      ].join("\n"),
    },
    expected: ["BlockAddressStepCheck", "RequestsStepCheck"].map(
      (name: string): ReadSeen => {
        return {
          file: "Server/Utils/SecurityCase/StepChecks/StepCheckRegistry.ts",
          name,
          kind: "captured",
        };
      },
    ),
  },
  {
    name: "the sources of address blocks",
    modules: {
      "Server/Utils/SecurityCase/StepChecks/Evidence/AddressBlocks.ts": [
        'import SecurityBlocklistAddressBlockSource from "./BlocklistAddressBlocks";',
        'import AwsWafBlockedRequests from "./AwsWafBlockedRequests";',
        "export const ADDRESS_BLOCK_SOURCES: Array<unknown> = [",
        "  SecurityBlocklistAddressBlockSource,",
        "  AwsWafBlockedRequests,",
        "];",
      ].join("\n"),
    },
    expected: [
      "SecurityBlocklistAddressBlockSource",
      "AwsWafBlockedRequests",
    ].map((name: string): ReadSeen => {
      return {
        file: "Server/Utils/SecurityCase/StepChecks/Evidence/AddressBlocks.ts",
        name,
        kind: "captured",
      };
    }),
  },
  {
    name: "the operators a filter group compares a column with",
    modules: {
      "Types/BaseDatabase/FilterGroups.ts": [
        'import Includes from "./Includes";',
        'import IncludesNoneOrNull from "./IncludesNoneOrNull";',
        "const GROUP_OPERATORS: ReadonlyArray<unknown> = [Includes, IncludesNoneOrNull];",
        "export default class FilterGroups {",
        "  public static isOperator(value: unknown): boolean {",
        "    return GROUP_OPERATORS.includes(value);",
        "  }",
        "}",
      ].join("\n"),
    },
    expected: ["Includes", "IncludesNoneOrNull"].map(
      (name: string): ReadSeen => {
        return {
          file: "Types/BaseDatabase/FilterGroups.ts",
          name,
          kind: "captured",
        };
      },
    ),
  },
  {
    name: "the metered plans, made where they were listed",
    modules: {
      "Server/Types/Billing/MeteredPlan/AllMeteredPlans.ts": [
        'import ActiveMonitoringMeteredPlanType from "./ActiveMonitoringMeteredPlan";',
        'import TelemetryMeteredPlanType from "./TelemetryMeteredPlan";',
        'import ProductType from "../../../../Types/MeteredPlan/ProductType";',
        "export const ActiveMonitoringMeteredPlan: ActiveMonitoringMeteredPlanType =",
        "  new ActiveMonitoringMeteredPlanType();",
        "export const LogDataIngestMeteredPlan: TelemetryMeteredPlanType =",
        "  new TelemetryMeteredPlanType({ productType: ProductType.Logs, unitCostInUSD: 0.1 / 15 });",
        "export class MeteredPlanUtil {",
        "  public static getAllMeteredPlans(): Array<unknown> {",
        "    return [ActiveMonitoringMeteredPlan, LogDataIngestMeteredPlan];",
        "  }",
        "}",
      ].join("\n"),
    },
    expected: [
      {
        file: "Server/Types/Billing/MeteredPlan/AllMeteredPlans.ts",
        name: "ActiveMonitoringMeteredPlanType",
        kind: "new",
      },
      {
        file: "Server/Types/Billing/MeteredPlan/AllMeteredPlans.ts",
        name: "TelemetryMeteredPlanType",
        kind: "new",
      },
    ],
  },
  {
    name: "an AI feature's budget label, copied from AIService",
    modules: {
      "Server/Utils/AI/SRE/ConfidenceSignal.ts": [
        'import { AI_CONFIDENCE_CLASSIFICATION_FEATURE } from "../../../Services/AIService";',
        "export const CONFIDENCE_CLASSIFICATION_FEATURE: string =",
        "  AI_CONFIDENCE_CLASSIFICATION_FEATURE;",
      ].join("\n"),
    },
    expected: [
      {
        file: "Server/Utils/AI/SRE/ConfidenceSignal.ts",
        name: "AI_CONFIDENCE_CLASSIFICATION_FEATURE",
        kind: "captured",
      },
    ],
  },
  {
    name: "the postmortem draft's select, spread from PostmortemRules'",
    modules: {
      "Server/Utils/AI/SRE/IncidentPostmortemRunner.ts": [
        'import { POSTMORTEM_RULE_INCIDENT_SELECT } from "./PostmortemRules";',
        "const DRAFT_SELECT = {",
        "  _id: true,",
        "  postmortemNote: true,",
        "  ...POSTMORTEM_RULE_INCIDENT_SELECT,",
        "};",
        "export default DRAFT_SELECT;",
      ].join("\n"),
    },
    expected: [
      {
        file: "Server/Utils/AI/SRE/IncidentPostmortemRunner.ts",
        name: "POSTMORTEM_RULE_INCIDENT_SELECT",
        kind: "captured",
      },
    ],
  },
  {
    name: "the affected resources argument, read from AffectedResourceLinks",
    modules: {
      "Server/Utils/AI/Toolbox/AlertWriteTools.ts": [
        "import {",
        "  AFFECTED_RESOURCES_ARGUMENT_NAME,",
        "  AFFECTED_RESOURCES_ARGUMENT_SCHEMA,",
        '} from "./AffectedResourceLinks";',
        "export const AddAlertAffectedResourcesTool: unknown = {",
        "  inputSchema: {",
        '    type: "object",',
        "    properties: {",
        "      [AFFECTED_RESOURCES_ARGUMENT_NAME]: AFFECTED_RESOURCES_ARGUMENT_SCHEMA,",
        "    },",
        "  },",
        "};",
      ].join("\n"),
    },
    expected: [
      {
        file: "Server/Utils/AI/Toolbox/AlertWriteTools.ts",
        name: "AFFECTED_RESOURCES_ARGUMENT_NAME",
        kind: "captured",
      },
      {
        file: "Server/Utils/AI/Toolbox/AlertWriteTools.ts",
        name: "AFFECTED_RESOURCES_ARGUMENT_SCHEMA",
        kind: "captured",
      },
    ],
  },
  {
    name: "a Data Security action's permissions, read from DataSecurityButtons",
    modules: {
      "Server/Utils/AI/Toolbox/DataSecurityFindingActionTools.ts": [
        'import { DATA_SECURITY_SCRUB_PERMISSIONS } from "../../DataSecurity/DataSecurityButtons";',
        "export const ScrubDataSecurityFindingTool: unknown = {",
        '  name: "scrub_data_security_finding",',
        "  requiredPermissions: DATA_SECURITY_SCRUB_PERMISSIONS,",
        "};",
      ].join("\n"),
    },
    expected: [
      {
        file: "Server/Utils/AI/Toolbox/DataSecurityFindingActionTools.ts",
        name: "DATA_SECURITY_SCRUB_PERMISSIONS",
        kind: "captured",
      },
    ],
  },
  {
    name: "a linked fix's repository columns, read from CodeHostAccess",
    modules: {
      "Server/Utils/DataSecurity/DataSecurityLinkedFixes.ts": [
        'import { CODE_HOST_REPOSITORY_SELECT } from "../CodeRepository/CodeHost/CodeHostAccess";',
        "export const LINKED_FIX_SELECT: unknown = {",
        "  _id: true,",
        "  codeRepository: CODE_HOST_REPOSITORY_SELECT,",
        "};",
      ].join("\n"),
    },
    expected: [
      {
        file: "Server/Utils/DataSecurity/DataSecurityLinkedFixes.ts",
        name: "CODE_HOST_REPOSITORY_SELECT",
        kind: "captured",
      },
    ],
  },
  {
    name: "an on-call chat's word for nobody, read from FeedPersonName",
    modules: {
      "Server/Utils/OnCall/OnCallChatByWorkspace.ts": [
        'import { FEED_NOBODY_NAMED } from "../Feed/FeedPersonName";',
        "export const ON_CALL_CHAT_NOBODY_NAMED: string = FEED_NOBODY_NAMED;",
      ].join("\n"),
    },
    expected: [
      {
        file: "Server/Utils/OnCall/OnCallChatByWorkspace.ts",
        name: "FEED_NOBODY_NAMED",
        kind: "captured",
      },
    ],
  },
  {
    name: "the invitation's sign-on link's lifetime, read from UserRegistrationToken",
    modules: {
      "Server/Utils/TeamMember/InvitationSsoSignInLink.ts": [
        'import { REGISTRATION_TOKEN_EXPIRY_IN_DAYS } from "../UserRegistrationToken";',
        "export const INVITATION_SSO_SIGN_IN_EXPIRY_IN_DAYS: number =",
        "  REGISTRATION_TOKEN_EXPIRY_IN_DAYS;",
      ].join("\n"),
    },
    expected: [
      {
        file: "Server/Utils/TeamMember/InvitationSsoSignInLink.ts",
        name: "REGISTRATION_TOKEN_EXPIRY_IN_DAYS",
        kind: "captured",
      },
    ],
  },
  {
    name: "Microsoft Teams' page form, when WorkspacePage declared what a page names",
    modules: {
      "Server/Utils/Workspace/WorkspacePage.ts": [
        'import OnCallDutyPolicyService from "../../Services/OnCallDutyPolicyService";',
        "export enum WorkspacePageTargetKind {",
        '  Schedule = "schedule",',
        '  Person = "user",',
        "}",
        "export function getPolicyService(): unknown {",
        "  return OnCallDutyPolicyService;",
        "}",
      ].join("\n"),
      "Server/Utils/Workspace/MicrosoftTeams/MicrosoftTeamsPage.ts": [
        'import { WorkspacePageTargetKind } from "../WorkspacePage";',
        "export const TARGET_NOUNS: Record<string, string> = {",
        '  [WorkspacePageTargetKind.Schedule]: "on-call schedule",',
        '  [WorkspacePageTargetKind.Person]: "person",',
        "};",
      ].join("\n"),
    },
    expected: [
      {
        file: "Server/Utils/Workspace/MicrosoftTeams/MicrosoftTeamsPage.ts",
        name: "WorkspacePageTargetKind",
        kind: "member",
      },
      // An incident's More actions, unchanged, read it the same way.
      {
        file: "Server/Utils/Workspace/MicrosoftTeams/Actions/IncidentMoreActions.ts",
        name: "WorkspacePageTargetKind",
        kind: "member",
      },
    ],
  },
  {
    name: "a call, as a module loads, of RuleRunRegistry's table built on first use",
    modules: {
      "Server/Services/CloudCostGroupService.ts": [
        'import RuleRunRegistry from "../Utils/Rules/RuleRun/RuleRunRegistry";',
        'import { RuleRunType } from "../../Types/Rules/RuleRun";',
        "export const ALERT_LABEL_RULE_RUN: unknown = RuleRunRegistry.getDefinition(",
        "  RuleRunType.AlertLabelRule,",
        ");",
      ].join("\n"),
    },
    // The table's own reads, which the call runs as this module loads.
    expected: [
      {
        file: "Server/Services/CloudCostGroupService.ts",
        name: "RuleRunRegistry",
        kind: "member",
      },
      {
        file: "Server/Utils/Rules/RuleRun/RuleRunRegistry.ts",
        name: "AlertService",
        kind: "captured",
      },
      {
        file: "Server/Utils/Rules/RuleRun/RuleRunRegistry.ts",
        name: "AlertLabelRuleEngineService",
        kind: "captured",
      },
    ],
  },
  {
    // As #12255 wrote it; the reader now reads the constant as it reads.
    name: "a cloud budget's cost group extras, copied from CloudCostAllocation",
    modules: {
      "Server/Utils/CloudCost/CloudBudgetSpendReader.ts": [
        'import { CLOUD_COST_ALLOCATION_NO_EXTRAS, CloudCostAllocationExtras } from "./CloudCostAllocation";',
        "const GROUP_FIGURES_ONLY: Readonly<CloudCostAllocationExtras> =",
        "  CLOUD_COST_ALLOCATION_NO_EXTRAS;",
        "const GROUP_TOP_SERVICES: Readonly<CloudCostAllocationExtras> = {",
        "  ...CLOUD_COST_ALLOCATION_NO_EXTRAS,",
        '  groupTops: ["service"],',
        "};",
        "export function getGroupExtras(",
        "  topServices: boolean,",
        "): Readonly<CloudCostAllocationExtras> {",
        "  return topServices ? GROUP_TOP_SERVICES : GROUP_FIGURES_ONLY;",
        "}",
      ].join("\n"),
    },
    expected: [
      {
        file: "Server/Utils/CloudCost/CloudBudgetSpendReader.ts",
        name: "CLOUD_COST_ALLOCATION_NO_EXTRAS",
        kind: "captured",
      },
    ],
  },
];

describe("the guard finds each read #11566 fixed, as the module read it before", () => {
  test.each(
    BEFORE_THE_FIXES.map((before: BeforeTheFix): [string, BeforeTheFix] => {
      return [before.name, before];
    }),
  )(
    "%s",
    (_name: string, before: BeforeTheFix) => {
      const reads: Array<ReadSeen> = seen(common.scan(before.modules).reads);

      expect(reads).toEqual(expect.arrayContaining(before.expected));

      // And nothing but what those modules read, or run.
      for (const read of reads) {
        expect({
          read,
          isOfTheseModules:
            Object.keys(before.modules).includes(read.file) ||
            before.expected.some((expected: ReadSeen): boolean => {
              return expected.file === read.file;
            }),
        }).toEqual({ read, isOfTheseModules: true });
      }

      for (const name of before.wholeAnyway || []) {
        expect(
          reads.filter((read: ReadSeen): boolean => {
            return read.name === name;
          }),
        ).toEqual([]);
      }
    },
    SCAN_TIMEOUT_IN_MS,
  );

  test("finds a table built on first use only when something builds it as it loads", () => {
    // The same registry, called only from a function: nothing runs at load.
    const reads: Array<LoadTimeRead> = common.scan({
      "Server/Services/CloudCostGroupService.ts": [
        'import RuleRunRegistry from "../Utils/Rules/RuleRun/RuleRunRegistry";',
        'import { RuleRunType } from "../../Types/Rules/RuleRun";',
        "export function getAlertLabelRuleRun(): unknown {",
        "  return RuleRunRegistry.getDefinition(RuleRunType.AlertLabelRule);",
        "}",
      ].join("\n"),
    }).reads;

    expect(reads.map(describeLoadTimeRead)).toEqual([]);
  });
});

/*
 * The rules the guard reads by, on modules of these tests' own: AService
 * and BService import each other, so they and every module either imports
 * and is imported by are one cycle. Table.ts is in it too: BService reads it.
 */
const SERVICES: Record<string, string> = {
  "Services/AService.ts": [
    'import BService from "./BService";',
    "export function helper(): number {",
    "  return 1;",
    "}",
    "export const VALUE: number = 2;",
    "class AService {",
    "  public peer(): unknown {",
    "    return BService;",
    "  }",
    "}",
    "export default new AService();",
  ].join("\n"),
  "Services/BService.ts": [
    'import AService from "./AService";',
    'import Table from "../Utils/Table";',
    "class BService {",
    "  public peer(): unknown {",
    "    return [AService, Table];",
    "  }",
    "}",
    "export default new BService();",
  ].join("\n"),
  // Imports nothing: outside every cycle.
  "Utils/Leaf.ts": "export const LEAF: string = 'leaf';\n",
};

const TABLE: string = "Utils/Table.ts";

// The reads found with these modules, and Table.ts as given.
function readsWith(
  table: string,
  extra: Record<string, string> = {},
): Array<string> {
  const scanned: LoadTimeReadsScan = new ModuleLoadReads(
    moduleFilesOf({ ...SERVICES, [TABLE]: table, ...extra }),
  ).scan();

  return scanned.reads.map((read: LoadTimeRead): string => {
    return `${read.file} ${read.name} ${read.kind}`;
  });
}

const IMPORT_A: string = 'import AService from "../Services/AService";';

describe("what the guard reads as a read, as a module loads", () => {
  test("its own modules are a cycle: the guard sees one", () => {
    const scanned: LoadTimeReadsScan = new ModuleLoadReads(
      moduleFilesOf({
        ...SERVICES,
        [TABLE]: `${IMPORT_A}\nexport default 1;\n`,
      }),
    ).scan();

    expect([...scanned.getCycle("Services/AService.ts")].sort()).toEqual([
      "Services/AService.ts",
      "Services/BService.ts",
    ]);
  });

  test("a table that takes an import as the module loads", () => {
    expect(
      readsWith(
        `${IMPORT_A}\nexport const TABLE: unknown = { a: AService };\n`,
      ),
    ).toEqual([`${TABLE} AService captured`]);
  });

  test("not one made in a function, nor one that reads it in a getter", () => {
    expect(
      readsWith(
        [
          IMPORT_A,
          "export function getTable(): unknown {",
          "  return { a: AService };",
          "}",
          "export const TABLE: unknown = {",
          "  get a(): unknown {",
          "    return AService;",
          "  },",
          "};",
          "export const later: () => unknown = (): unknown => {",
          "  return AService;",
          "};",
        ].join("\n"),
      ),
    ).toEqual([]);
  });

  test("a static member, a decorator and a computed member name", () => {
    expect(
      readsWith(
        [
          IMPORT_A,
          "function Mark(_value: unknown): (target: unknown) => void {",
          "  return (): void => {};",
          "}",
          "@Mark(AService)",
          "export class Holder {",
          "  public static readonly service: unknown = AService;",
          "  public [String(AService)]: number = 1;",
          "}",
        ].join("\n"),
      ),
    ).toEqual([
      `${TABLE} AService captured`,
      `${TABLE} AService captured`,
      `${TABLE} AService captured`,
    ]);
  });

  test("a class made as the module loads: its fields and its constructor", () => {
    expect(
      readsWith(
        [
          IMPORT_A,
          "class Holder {",
          "  private readonly service: unknown = AService;",
          "  public readonly peer: unknown;",
          "  public constructor() {",
          "    this.peer = AService.peer();",
          "  }",
          "}",
          "export default new Holder();",
        ].join("\n"),
      ),
    ).toEqual([
      `${TABLE} AService captured`,
      `${TABLE} AService member`,
      // The method the constructor calls runs then too, and reads BService.
      "Services/AService.ts BService captured",
    ]);
  });

  test("not a class only defined: its fields and constructor wait for `new`", () => {
    expect(
      readsWith(
        [
          IMPORT_A,
          "export default class Holder {",
          "  private readonly service: unknown = AService;",
          "  public peer(): unknown {",
          "    return this.service;",
          "  }",
          "}",
        ].join("\n"),
      ),
    ).toEqual([]);
  });

  test("a function the module calls as it loads, and one it hands map", () => {
    expect(
      readsWith(
        [
          IMPORT_A,
          "function build(): Array<unknown> {",
          "  return [AService];",
          "}",
          "export const TABLE: Array<unknown> = build();",
          "export const MAPPED: Array<unknown> = [1].map((): unknown => {",
          "  return AService;",
          "});",
          "export const NOW: unknown = ((): unknown => {",
          "  return AService;",
          "})();",
        ].join("\n"),
      ),
    ).toEqual([
      `${TABLE} AService captured`,
      `${TABLE} AService captured`,
      `${TABLE} AService captured`,
    ]);
  });

  test("not a callback it hands on to run later", () => {
    expect(
      readsWith(
        [
          IMPORT_A,
          "export const LATER: Promise<unknown> = Promise.resolve().then((): unknown => {",
          "  return AService;",
          "});",
          "setTimeout((): void => {",
          "  AService.peer();",
          "}, 0);",
        ].join("\n"),
      ),
    ).toEqual([]);
  });

  test("a constant the other module exports, but not a function it declares", () => {
    expect(
      readsWith(
        [
          'import { VALUE, helper } from "../Services/AService";',
          IMPORT_A,
          "export const COPIED: number = VALUE;",
          "export const HELPER: () => number = helper;",
          "export const CALLED: number = helper();",
        ].join("\n"),
      ),
    ).toEqual([`${TABLE} VALUE captured`]);
  });

  test("not a module outside the cycle, nor an import used as a type", () => {
    expect(
      readsWith(
        [
          'import { LEAF } from "./Leaf";',
          IMPORT_A,
          "export const NAME: string = LEAF;",
          "export const SERVICE: typeof AService | null = null;",
          // In the cycle all the same: AService is read, when this is called.
          "export function peer(): unknown {",
          "  return AService;",
          "}",
        ].join("\n"),
      ),
    ).toEqual([]);
  });

  test("not a name declared again where it is read", () => {
    expect(
      readsWith(
        [
          IMPORT_A,
          "export const TABLE: unknown = ((AService: number): number => {",
          "  return AService;",
          "})(1);",
        ].join("\n"),
      ),
    ).toEqual([]);
  });

  test("`new`, `extends` and a spread of what the cycle exports throw as the module loads", () => {
    expect(
      readsWith(
        [
          'import Base from "../Services/Base";',
          "export class Child extends Base {}",
          "export const MADE: Base = new Base();",
          "export const SPREAD: Array<unknown> = [...Base.list];",
        ].join("\n"),
        {
          "Services/Base.ts": [
            'import Table from "../Utils/Table";',
            "export default class Base {",
            "  public static list: Array<unknown> = [];",
            "  public table(): unknown {",
            "    return Table;",
            "  }",
            "}",
          ].join("\n"),
        },
      ),
    ).toEqual([
      `${TABLE} Base extends`,
      `${TABLE} Base new`,
      `${TABLE} Base member`,
    ]);
  });

  test("a function of another module of the cycle that this one calls as it loads", () => {
    expect(
      readsWith(
        `${IMPORT_A}\nexport function getA(): unknown {\n  return AService;\n}\n`,
        {
          "Utils/Reader.ts": [
            'import { getA } from "./Table";',
            'import BService from "../Services/BService";',
            "export const READ: unknown = getA();",
            "export function peer(): unknown {",
            "  return BService;",
            "}",
          ].join("\n"),
          "Services/BService.ts": [
            'import AService from "./AService";',
            'import Table from "../Utils/Table";',
            'import { READ } from "../Utils/Reader";',
            "class BService {",
            "  public peer(): unknown {",
            "    return [AService, Table, READ];",
            "  }",
            "}",
            "export default new BService();",
          ].join("\n"),
        },
      ),
    ).toEqual([`${TABLE} AService captured`]);
  });

  test("a re-export made before the module's first import of its cycle is there; one made after is not", () => {
    const leafFirst: Record<string, string> = {
      "Services/AService.ts": [
        'import { LEAF } from "../Utils/Leaf";',
        'import BService from "./BService";',
        "export { LEAF };",
        "export default { peer: (): unknown => BService };",
      ].join("\n"),
    };
    const leafAfter: Record<string, string> = {
      "Services/AService.ts": [
        'import BService from "./BService";',
        'import { LEAF } from "../Utils/Leaf";',
        "export { LEAF };",
        "export default { peer: (): unknown => BService };",
      ].join("\n"),
    };
    const table: string = [
      'import { LEAF } from "../Services/AService";',
      "export const NAME: string = LEAF;",
    ].join("\n");

    expect(readsWith(table, leafFirst)).toEqual([]);
    expect(readsWith(table, leafAfter)).toEqual([`${TABLE} LEAF captured`]);
  });

  test("a namespace import's member, not the namespace itself", () => {
    expect(
      readsWith(
        [
          'import * as A from "../Services/AService";',
          "export const NAMESPACE: unknown = A;",
          "export const VALUE: number = A.VALUE;",
          "export const HELPER: unknown = A.helper;",
        ].join("\n"),
      ),
    ).toEqual([`${TABLE} A captured`]);
  });
});
