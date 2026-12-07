/**
 * Comprehensive unit and end-to-end MCP handler tests for curated Closed-Loop
 * AI SRE & Automation tools (`Tools/ClosedLoopTools.ts`).
 *
 * Verifies:
 * - Zero duplicate tool names across `generateAllTools()` (including shared
 *   `get_ai_investigation` owned by `SreIntelligenceTools`)
 * - Schema validity (Ajv compilation, `additionalProperties: false`, no
 *   `example` keys, non-empty titles/descriptions) & MCP annotations parity
 * - Strict `MCP_READ_ONLY` enforcement (strips all 5 mutating tools from
 *   `tools/list` and refuses execution at `ToolHandler` & `executeClosedLoopTool`)
 * - OAuth read-only scope (`McpOAuthScope.Read`) refusal via `RequestGate`,
 *   `ToolHandler`, and `executeClosedLoopTool`, plus `oneuptime_call_read_tool`
 *   guardrails
 * - Single-tenant `projectId` pinning, non-root/non-master-admin enforcement,
 *   fresh RBAC & team membership resolution, API key plan cutoffs
 * - `AIRunOutputReadFilter` & private incident/alert visibility filtering on
 *   `list_ai_insights`, `list_code_tasks`, `list_auto_remediation_suggestions`,
 *   `get_ai_outcomes`, `confirm_or_dismiss_insight`, `trigger_runbook`, and
 *   `start_code_task`
 * - End-to-end execution, validation, RBAC, and error mapping for all 4 new
 *   read tools and all 5 write tools, plus MCP SDK `Client` + `InMemoryTransport`
 */

import {
  afterEach,
  beforeEach,
  describe,
  expect,
  it,
  jest,
} from "@jest/globals";
import { Client } from "@modelcontextprotocol/sdk/client/index.js";
import { InMemoryTransport } from "@modelcontextprotocol/sdk/inMemory.js";
import { AjvJsonSchemaValidator } from "@modelcontextprotocol/sdk/validation/ajv-provider.js";
import ChangeEvent from "Common/Models/AnalyticsModels/ChangeEvent";
import AIInsight from "Common/Models/DatabaseModels/AIInsight";
import AIRun from "Common/Models/DatabaseModels/AIRun";
import AutoRemediationSuggestion from "Common/Models/DatabaseModels/AutoRemediationSuggestion";
import CodeRepository from "Common/Models/DatabaseModels/CodeRepository";
import Incident from "Common/Models/DatabaseModels/Incident";
import McpOAuthGrant from "Common/Models/DatabaseModels/McpOAuthGrant";
import Runbook from "Common/Models/DatabaseModels/Runbook";
import RunbookExecution from "Common/Models/DatabaseModels/RunbookExecution";
import ScheduledMaintenance from "Common/Models/DatabaseModels/ScheduledMaintenance";
import Service from "Common/Models/DatabaseModels/Service";
import AccessTokenService from "Common/Server/Services/AccessTokenService";
import AIInsightService from "Common/Server/Services/AIInsightService";
import AIRunService from "Common/Server/Services/AIRunService";
import AlertService from "Common/Server/Services/AlertService";
import ApiKeyService from "Common/Server/Services/ApiKeyService";
import AutoRemediationSuggestionService from "Common/Server/Services/AutoRemediationSuggestionService";
import ChangeEventService from "Common/Server/Services/ChangeEventService";
import IncidentService from "Common/Server/Services/IncidentService";
import ProjectService from "Common/Server/Services/ProjectService";
import RunbookExecutionService from "Common/Server/Services/RunbookExecutionService";
import RunbookService from "Common/Server/Services/RunbookService";
import ScheduledMaintenanceService from "Common/Server/Services/ScheduledMaintenanceService";
import ServiceService from "Common/Server/Services/ServiceService";
import TeamMemberService from "Common/Server/Services/TeamMemberService";
import UserService from "Common/Server/Services/UserService";
import AIRunOutputReadFilter from "Common/Server/Utils/AI/AIRunOutputReadFilter";
import ExternalPullRequestWatch from "Common/Server/Utils/AI/CodeFix/ExternalPullRequestWatch";
import CodeTaskAccess from "Common/Server/Utils/AI/CodeTask/CodeTaskAccess";
import CodeTaskContextBuilder from "Common/Server/Utils/AI/CodeTask/CodeTaskContextBuilder";
import CodeTaskGate from "Common/Server/Utils/AI/CodeTask/CodeTaskGate";
import CodeTaskListQuery from "Common/Server/Utils/AI/CodeTask/CodeTaskListQuery";
import CodeTaskPresenter from "Common/Server/Utils/AI/CodeTask/CodeTaskPresenter";
import CodeTaskRuns from "Common/Server/Utils/AI/CodeTask/CodeTaskRuns";
import AiOutcomesReader from "Common/Server/Utils/AI/Outcomes/AiOutcomesReader";
import APIKeyAccessPermission from "Common/Server/Utils/APIKey/AccessPermission";
import CallerPlan from "Common/Server/Utils/Billing/CallerPlan";
import PlanCutoffCredentialAccess from "Common/Server/Utils/Billing/PlanCutoffCredentialAccess";
import RunbookPrivateRecordAccess from "Common/Server/Utils/Runbook/RunbookPrivateRecordAccess";
import RunbookRunAccess from "Common/Server/Utils/Runbook/RunbookRunAccess";
import { RUNBOOK_RUN_NOT_QUEUED_REASON } from "Common/Server/Utils/Runbook/RunbookStarter";
import ServerProducts from "Common/Server/Utils/ServerProducts/ServerProducts";
import AIInsightHumanVerdict from "Common/Types/AI/AIInsightHumanVerdict";
import AIInsightSeverity from "Common/Types/AI/AIInsightSeverity";
import AIInsightStatus from "Common/Types/AI/AIInsightStatus";
import AIInsightType from "Common/Types/AI/AIInsightType";
import McpOAuthConfig from "Common/Server/Utils/Mcp/McpOAuthConfig";
import {
  AiOutcomes,
  AiOutcomesPart,
  AiOutcomesRecords,
} from "Common/Types/AI/AiOutcomes";
import AIRunStatus from "Common/Types/AI/AIRunStatus";
import {
  CodeTaskContextType,
  CodeTaskListFilter,
  CodeTaskOriginType,
  CodeTaskState,
  CodeTaskSummaryJSON,
} from "Common/Types/AI/CodeTask";
import { ExternalPullRequestWatchMode } from "Common/Types/AI/FixProductionBaseline";
import FixProductionCheck from "Common/Types/AI/FixProductionCheck";
import FixProductionStatus from "Common/Types/AI/FixProductionStatus";
import PullRequestState from "Common/Types/CodeRepository/PullRequestState";
import AutoRemediationExecutionMode from "Common/Types/AutoRemediation/AutoRemediationExecutionMode";
import AutoRemediationSuggestionStatus from "Common/Types/AutoRemediation/AutoRemediationSuggestionStatus";
import AutoRemediationSuggestionType from "Common/Types/AutoRemediation/AutoRemediationSuggestionType";
import AutoRemediationVerificationStatus from "Common/Types/AutoRemediation/AutoRemediationVerificationStatus";
import DatabaseCommonInteractionProps from "Common/Types/BaseDatabase/DatabaseCommonInteractionProps";
import { PlanType } from "Common/Types/Billing/SubscriptionPlan";
import Email from "Common/Types/Email";
import BadDataException from "Common/Types/Exception/BadDataException";
import NotAuthorizedException from "Common/Types/Exception/NotAuthorizedException";
import NotFoundException from "Common/Types/Exception/NotFoundException";
import PaymentRequiredException from "Common/Types/Exception/PaymentRequiredException";
import ProductSwitchedOffException from "Common/Types/Exception/ProductSwitchedOffException";
import { JSONObject } from "Common/Types/JSON";
import McpOAuthScope from "Common/Types/Mcp/McpOAuthScope";
import ObjectID from "Common/Types/ObjectID";
import Permission, {
  UserGlobalAccessPermission,
  UserPermission,
  UserTenantAccessPermission,
} from "Common/Types/Permission";
import PositiveNumber from "Common/Types/PositiveNumber";
import ProductKey from "Common/Types/Product/ProductKey";
import { ServerProductOffReason } from "Common/Types/Product/ServerProductOffReason";
import RunbookExecutionStatus from "Common/Types/Runbook/RunbookExecutionStatus";
import RunbookStepType from "Common/Types/Runbook/RunbookStepType";
import UserType from "Common/Types/UserType";
import {
  ChangeEventAttribute,
  ChangeEventSource,
  ChangeEventType,
} from "Common/Utils/Telemetry/ChangeEventFields";
import QueueRunbook from "../../Runbook/Services/QueueRunbook";
import QueueWorkflow from "../../Workflow/Services/QueueWorkflow";
import * as RunRecordValuesModule from "../../Workflow/Utils/RunRecordValues";
import WorkflowRunAccess from "../../Workflow/Utils/WorkflowRunAccess";
import { registerToolHandlers } from "../Handlers/ToolHandler";
import RequestGate, { McpToolAccess } from "../OAuth/RequestGate";
import { McpServer, createMCPServerInstance } from "../Server/MCPServer";
import { OneUptimeApiError } from "../Services/OneUptimeApiService";
import { CALL_READ_TOOL_NAME } from "../Tools/CallReadTool";
import {
  assertScopedClosedLoopContext,
  CLOSED_LOOP_READ_TOOL_NAMES,
  CLOSED_LOOP_TOOL_SPECS,
  CLOSED_LOOP_TOOLSET_TOOL_NAMES,
  CLOSED_LOOP_WRITE_TOOL_NAMES,
  ClosedLoopToolContext,
  executeClosedLoopTool,
  generateClosedLoopTools,
  isClosedLoopTool,
  isReadOnlyClosedLoopTool,
  isWriteClosedLoopTool,
  resolveClosedLoopContext,
  SHARED_CLOSED_LOOP_READ_TOOL_NAMES,
} from "../Tools/ClosedLoopTools";
import * as ToolGenerator from "../Tools/ToolGenerator";
import { applyWritePolicy, generateAllTools } from "../Tools/ToolGenerator";
import { filterToolsByToolsets, parseToolsetsQuery } from "../Tools/Toolsets";
import McpCredentialUtil, { McpCredential } from "../Types/McpCredential";
import { McpToolInfo } from "../Types/McpTypes";

jest.mock("Common/Server/Utils/Logger", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "Common/Server/Utils/Logger",
  ) as Record<string, unknown>;

  return {
    ...actual,
    __esModule: true,
    default: {
      info: jest.fn(),
      error: jest.fn(),
      warn: jest.fn(),
      debug: jest.fn(),
      trace: jest.fn(),
    },
  };
});
jest.mock("../Utils/MCPLogger");

const PROJECT_A_ID: ObjectID = new ObjectID(
  "10000000-0000-4000-8000-0000000000aa",
);
const PROJECT_B_ID: ObjectID = new ObjectID(
  "20000000-0000-4000-8000-0000000000bb",
);
const USER_ID: ObjectID = new ObjectID("30000000-0000-4000-8000-000000000011");
const TEAM_ID: ObjectID = new ObjectID("40000000-0000-4000-8000-000000000022");
const API_KEY_ID: ObjectID = new ObjectID(
  "50000000-0000-4000-8000-000000000033",
);
const API_KEY_UUID: string = "550e8400-e29b-41d4-a716-4466554400aa";
const INSIGHT_ID: ObjectID = new ObjectID(
  "60000000-0000-4000-8000-000000000001",
);
const SERVICE_ID: ObjectID = new ObjectID(
  "60000000-0000-4000-8000-000000000002",
);
const REPO_ID: ObjectID = new ObjectID("60000000-0000-4000-8000-000000000003");
const INCIDENT_ID: ObjectID = new ObjectID(
  "60000000-0000-4000-8000-000000000004",
);
const ALERT_ID: ObjectID = new ObjectID("60000000-0000-4000-8000-000000000005");
const MAINTENANCE_ID: ObjectID = new ObjectID(
  "60000000-0000-4000-8000-000000000006",
);
const RUNBOOK_ID: ObjectID = new ObjectID(
  "60000000-0000-4000-8000-000000000007",
);
const EXECUTION_ID: ObjectID = new ObjectID(
  "60000000-0000-4000-8000-000000000008",
);
const WORKFLOW_ID: ObjectID = new ObjectID(
  "60000000-0000-4000-8000-000000000009",
);
const TASK_ID: ObjectID = new ObjectID("60000000-0000-4000-8000-00000000000a");
const SUGGESTION_ID: ObjectID = new ObjectID(
  "60000000-0000-4000-8000-00000000000b",
);
const AI_RUN_ID: ObjectID = new ObjectID(
  "60000000-0000-4000-8000-00000000000c",
);
const DASHBOARD_BASE: string = "https://oneuptime.com/dashboard";

// Constructed dynamically so secret scanners never see a literal secret token.
const DUMMY_SECRET_TOKEN: string = [
  "ghp",
  "1234567890abcdef1234567890abcdef1234",
].join("_");

function makePermissionRow(
  permission: Permission,
  options?: { isBlock?: boolean; labelIds?: Array<ObjectID> },
): UserPermission {
  return {
    _type: "UserPermission",
    permission,
    labelIds: options?.labelIds || [],
    isBlockPermission: options?.isBlock === true,
  } as UserPermission;
}

function makeTenantAccess(
  projectId: ObjectID,
  permissions: Array<UserPermission>,
): UserTenantAccessPermission {
  return {
    _type: "UserTenantAccessPermission",
    projectId,
    permissions,
  } as UserTenantAccessPermission;
}

function makeGlobalAccess(
  projectIds: Array<ObjectID>,
): UserGlobalAccessPermission {
  return {
    _type: "UserGlobalAccessPermission",
    projectIds,
    globalPermissions: [Permission.CurrentUser],
  } as UserGlobalAccessPermission;
}

function makeOAuthCredential(options?: {
  projectId?: ObjectID;
  userId?: ObjectID;
  isMasterAdmin?: boolean;
  scopes?: Array<McpOAuthScope>;
}): McpCredential {
  const grant: McpOAuthGrant = new McpOAuthGrant();
  const scopes: Array<McpOAuthScope> = options?.scopes || [
    McpOAuthScope.Read,
    McpOAuthScope.Write,
  ];

  grant._id = ObjectID.generate().toString();
  grant.projectId = options?.projectId || PROJECT_A_ID;
  grant.userId = options?.userId || USER_ID;
  grant.clientId = "cursor-client";
  grant.name = "Cursor";
  grant.scope = scopes.join(" ");

  return McpCredentialUtil.fromPrincipal({
    grant,
    user: {
      id: grant.userId,
      email: new Email("sre@example.com"),
      name: "SRE Engineer",
      isMasterAdmin: options?.isMasterAdmin === true,
    },
    scopes,
  });
}

function makeScopedContext(options?: {
  projectId?: ObjectID;
  tenantId?: ObjectID;
  userId?: ObjectID | undefined;
  userType?: UserType;
  permissions?: Array<UserPermission>;
  userTeamIds?: Array<ObjectID>;
  isRoot?: boolean;
  isMasterAdmin?: boolean;
  isMultiTenantRequest?: boolean;
  isReadOnlyCredential?: boolean;
}): ClosedLoopToolContext {
  const projectId: ObjectID = options?.projectId || PROJECT_A_ID;
  const tenantId: ObjectID = options?.tenantId || projectId;
  const permissions: Array<UserPermission> = options?.permissions || [
    makePermissionRow(Permission.ProjectMember),
  ];

  const props: DatabaseCommonInteractionProps = {
    tenantId,
    userType: options?.userType || UserType.User,
    ...(options?.userId !== undefined
      ? { userId: options.userId }
      : options?.userType === UserType.API
        ? {}
        : { userId: USER_ID }),
    ...(options?.userTeamIds ? { userTeamIds: options.userTeamIds } : {}),
    ...(options?.isRoot ? { isRoot: true } : {}),
    ...(options?.isMasterAdmin ? { isMasterAdmin: true } : {}),
    ...(options?.isMultiTenantRequest ? { isMultiTenantRequest: true } : {}),
    isReadOnlyCredential: options?.isReadOnlyCredential === true,
    currentPlan: PlanType.Enterprise,
    userTenantAccessPermission: {
      [tenantId.toString()]: makeTenantAccess(tenantId, permissions),
    },
  };

  return {
    projectId,
    props,
  };
}

function keysIn(value: unknown): Array<string> {
  if (!value || typeof value !== "object") {
    return [];
  }
  if (Array.isArray(value)) {
    return value.flatMap(keysIn);
  }
  return Object.entries(value as Record<string, unknown>).flatMap(
    ([key, member]: [string, unknown]): Array<string> => {
      return [key, ...keysIn(member)];
    },
  );
}

describe("Closed-Loop AI SRE & Automation MCP Tools", () => {
  const originalReadOnly: string | undefined = process.env["MCP_READ_ONLY"];

  beforeEach(() => {
    delete process.env["MCP_READ_ONLY"];
    jest.restoreAllMocks();
  });

  afterEach(() => {
    if (originalReadOnly === undefined) {
      delete process.env["MCP_READ_ONLY"];
    } else {
      process.env["MCP_READ_ONLY"] = originalReadOnly;
    }
    jest.restoreAllMocks();
  });

  /*
   * -------------------------------------------------------------------------
   * 1. Catalog integrity, zero duplicates, schema validity, annotations
   * -------------------------------------------------------------------------
   */
  describe("catalog integrity, deduplication, and annotations", () => {
    it("registers zero duplicate tool names across generateAllTools() and keeps get_ai_investigation unique", () => {
      const allTools: Array<McpToolInfo> = generateAllTools();
      const names: Array<string> = allTools.map((t: McpToolInfo): string => {
        return t.name;
      });
      const uniqueNames: Set<string> = new Set<string>(names);

      expect(uniqueNames.size).toBe(names.length);
      expect(
        names.filter((name: string): boolean => {
          return name === "get_ai_investigation";
        }),
      ).toHaveLength(1);
      expect(SHARED_CLOSED_LOOP_READ_TOOL_NAMES).toEqual([
        "get_ai_investigation",
      ]);
      expect(CLOSED_LOOP_TOOLSET_TOOL_NAMES).toContain("get_ai_investigation");
      expect(CLOSED_LOOP_READ_TOOL_NAMES).toEqual([
        "list_ai_insights",
        "list_code_tasks",
        "list_auto_remediation_suggestions",
        "get_ai_outcomes",
        "get_pull_request_production_verdict",
      ]);
      expect(CLOSED_LOOP_WRITE_TOOL_NAMES).toEqual([
        "record_deployment",
        "trigger_runbook",
        "trigger_workflow",
        "confirm_or_dismiss_insight",
        "start_code_task",
        "watch_pull_request_in_production",
      ]);
    });

    it("generates Ajv-valid schemas with additionalProperties: false, no example keys, and proper annotations", () => {
      const generated: Array<McpToolInfo> = generateClosedLoopTools();
      const validator: AjvJsonSchemaValidator = new AjvJsonSchemaValidator();

      expect(generated).toHaveLength(CLOSED_LOOP_TOOL_SPECS.length);

      for (const tool of generated) {
        expect(isClosedLoopTool(tool.name)).toBe(true);
        expect((tool.title || "").trim().length).toBeGreaterThan(0);
        expect(tool.description.trim().length).toBeGreaterThan(0);
        expect(tool.tableName).toBe("ClosedLoop");
        expect(tool.apiPath).toBe("");
        expect(tool.inputSchema.additionalProperties).toBe(false);
        expect(keysIn(tool.inputSchema)).not.toContain("example");
        expect(() => {
          return validator.getValidator(tool.inputSchema as never);
        }).not.toThrow();

        if (isReadOnlyClosedLoopTool(tool.name)) {
          expect(isWriteClosedLoopTool(tool.name)).toBe(false);
          expect(tool.annotations?.readOnlyHint).toBe(true);
          expect(tool.annotations?.destructiveHint).toBe(false);
          expect(tool.annotations?.openWorldHint).toBe(false);
          expect(tool.annotations?.idempotentHint).toBe(true);
          expect(RequestGate.getToolAccess(tool.name, generated)).toBe(
            McpToolAccess.Read,
          );
        } else {
          expect(isWriteClosedLoopTool(tool.name)).toBe(true);
          expect(tool.annotations?.readOnlyHint).toBe(false);
          expect(tool.annotations?.destructiveHint).toBe(true);
          expect(RequestGate.getToolAccess(tool.name, generated)).toBe(
            McpToolAccess.Write,
          );
        }
      }

      const byName: Map<string, McpToolInfo> = new Map(
        generated.map((t: McpToolInfo): [string, McpToolInfo] => {
          return [t.name, t];
        }),
      );
      expect(byName.get("trigger_runbook")?.annotations?.openWorldHint).toBe(
        true,
      );
      expect(byName.get("trigger_workflow")?.annotations?.openWorldHint).toBe(
        true,
      );
      expect(byName.get("start_code_task")?.annotations?.openWorldHint).toBe(
        true,
      );
      expect(byName.get("record_deployment")?.annotations?.openWorldHint).toBe(
        false,
      );
      expect(
        byName.get("confirm_or_dismiss_insight")?.annotations?.openWorldHint,
      ).toBe(false);
      expect(
        byName.get("confirm_or_dismiss_insight")?.annotations?.idempotentHint,
      ).toBe(true);
      expect(
        byName.get("watch_pull_request_in_production")?.annotations
          ?.openWorldHint,
      ).toBe(true);
      expect(
        byName.get("watch_pull_request_in_production")?.annotations
          ?.idempotentHint,
      ).toBe(true);
      expect(
        byName.get("get_pull_request_production_verdict")?.annotations
          ?.readOnlyHint,
      ).toBe(true);
    });

    it("wires closed-loop tools into closed-loop (alias ai), sre (read-only only), and domain toolsets", () => {
      const allTools: Array<McpToolInfo> = generateAllTools();

      expect(parseToolsetsQuery("ai")).toEqual({
        explicit: true,
        toolsets: ["closed-loop"],
        invalid: [],
      });

      const closedLoopNames: Set<string> = new Set(
        filterToolsByToolsets(allTools, ["closed-loop"]).map(
          (t: McpToolInfo): string => {
            return t.name;
          },
        ),
      );
      for (const expected of CLOSED_LOOP_TOOLSET_TOOL_NAMES) {
        expect(closedLoopNames.has(expected)).toBe(true);
      }

      const sreTools: Array<McpToolInfo> = filterToolsByToolsets(allTools, [
        "sre",
      ]);
      const sreNames: Set<string> = new Set(
        sreTools.map((t: McpToolInfo): string => {
          return t.name;
        }),
      );
      for (const readTool of [
        ...SHARED_CLOSED_LOOP_READ_TOOL_NAMES,
        ...CLOSED_LOOP_READ_TOOL_NAMES,
      ]) {
        expect(sreNames.has(readTool)).toBe(true);
      }
      for (const writeTool of CLOSED_LOOP_WRITE_TOOL_NAMES) {
        expect(sreNames.has(writeTool)).toBe(false);
      }

      const workflowNames: Set<string> = new Set(
        filterToolsByToolsets(allTools, ["workflows"]).map(
          (t: McpToolInfo): string => {
            return t.name;
          },
        ),
      );
      expect(workflowNames.has("trigger_runbook")).toBe(true);
      expect(workflowNames.has("trigger_workflow")).toBe(true);

      const telemetryNames: Set<string> = new Set(
        filterToolsByToolsets(allTools, ["telemetry"]).map(
          (t: McpToolInfo): string => {
            return t.name;
          },
        ),
      );
      expect(telemetryNames.has("record_deployment")).toBe(true);
      expect(telemetryNames.has("list_ai_insights")).toBe(true);
    });
  });

  /*
   * -------------------------------------------------------------------------
   * 2. MCP_READ_ONLY, OAuth read-only scope, RequestGate, and oneuptime_call_read_tool
   * -------------------------------------------------------------------------
   */
  describe("MCP_READ_ONLY, OAuth write-scope, and call_read_tool guardrails", () => {
    it("MCP_READ_ONLY strips all 5 mutating closed-loop tools and preserves all 5 read tools", () => {
      const allTools: Array<McpToolInfo> = generateAllTools();
      const filtered: Array<McpToolInfo> = applyWritePolicy(allTools, {
        readOnly: true,
        allowDestructive: true,
      });
      const filteredNames: Set<string> = new Set(
        filtered.map((t: McpToolInfo): string => {
          return t.name;
        }),
      );

      for (const writeTool of CLOSED_LOOP_WRITE_TOOL_NAMES) {
        expect(filteredNames.has(writeTool)).toBe(false);
      }
      for (const readTool of [
        ...SHARED_CLOSED_LOOP_READ_TOOL_NAMES,
        ...CLOSED_LOOP_READ_TOOL_NAMES,
      ]) {
        expect(filteredNames.has(readTool)).toBe(true);
      }
    });

    it("MCP_READ_ONLY refuses direct executeClosedLoopTool calls for every mutating tool without touching any service", async () => {
      process.env["MCP_READ_ONLY"] = "true";

      const changeSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
        ChangeEventService,
        "create",
      );
      const runbookSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
        RunbookExecutionService,
        "create",
      );
      const workflowSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
        QueueWorkflow,
        "addWorkflowToQueue",
      );
      const verdictSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
        AIInsightService,
        "applyHumanVerdict",
      );
      const codeTaskSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
        CodeTaskRuns,
        "start",
      );

      const ctx: ClosedLoopToolContext = makeScopedContext();

      for (const toolName of CLOSED_LOOP_WRITE_TOOL_NAMES) {
        await expect(
          executeClosedLoopTool(toolName, {}, McpCredentialUtil.none(), {
            ctx,
          }),
        ).rejects.toMatchObject({
          statusCode: 403,
          message: expect.stringContaining("MCP_READ_ONLY"),
        });
      }

      expect(changeSpy).not.toHaveBeenCalled();
      expect(runbookSpy).not.toHaveBeenCalled();
      expect(workflowSpy).not.toHaveBeenCalled();
      expect(verdictSpy).not.toHaveBeenCalled();
      expect(codeTaskSpy).not.toHaveBeenCalled();
    });

    it("MCP_READ_ONLY blocks all 5 mutating closed-loop tools through MCP ToolHandler", async () => {
      process.env["MCP_READ_ONLY"] = "true";
      jest.spyOn(ToolGenerator, "getServerWritePolicy").mockReturnValue({
        readOnly: true,
        allowDestructive: true,
      });

      const readOnlyTools: Array<McpToolInfo> = applyWritePolicy(
        generateAllTools(),
        { readOnly: true, allowDestructive: true },
      );

      const [clientTransport, serverTransport]: [
        InMemoryTransport,
        InMemoryTransport,
      ] = InMemoryTransport.createLinkedPair();

      const mcpServer: McpServer = createMCPServerInstance();
      registerToolHandlers(
        mcpServer,
        readOnlyTools,
        makeOAuthCredential({
          scopes: [McpOAuthScope.Read, McpOAuthScope.Write],
        }),
      );
      await mcpServer.connect(serverTransport);

      const client: Client = new Client({
        name: "closed-loop-read-only-test",
        version: "1.0.0",
      });
      await client.connect(clientTransport);

      try {
        for (const writeTool of CLOSED_LOOP_WRITE_TOOL_NAMES) {
          const result: {
            isError?: boolean;
            content: Array<{ text?: string }>;
          } = (await client.callTool({
            name: writeTool,
            arguments: {},
          })) as { isError?: boolean; content: Array<{ text?: string }> };

          expect(result.isError).toBe(true);
          expect(result.content[0]?.text).toContain("MCP_READ_ONLY");
        }
      } finally {
        await client.close();
        await mcpServer.close();
      }
    });

    it("RequestGate enforces OAuth write scope on mutating closed-loop tools and allows read-only tools", () => {
      jest.spyOn(McpOAuthConfig, "isEnabled").mockReturnValue(true);
      const allTools: Array<McpToolInfo> = generateAllTools();
      const readOnlyCred: McpCredential = makeOAuthCredential({
        scopes: [McpOAuthScope.Read],
      });
      const writeCred: McpCredential = makeOAuthCredential({
        scopes: [McpOAuthScope.Read, McpOAuthScope.Write],
      });

      for (const writeTool of CLOSED_LOOP_WRITE_TOOL_NAMES) {
        const body: Record<string, unknown> = {
          jsonrpc: "2.0",
          id: 1,
          method: "tools/call",
          params: { name: writeTool, arguments: {} },
        };
        const challenge: { statusCode: number; headerValue: string } | null =
          RequestGate.getChallenge({
            credential: readOnlyCred,
            body,
            tools: allTools,
          });
        expect(challenge).not.toBeNull();
        expect(challenge?.statusCode).toBe(403);
        expect(challenge?.headerValue).toContain("insufficient_scope");

        expect(
          RequestGate.getChallenge({
            credential: writeCred,
            body,
            tools: allTools,
          }),
        ).toBeNull();
      }

      for (const readTool of [
        ...SHARED_CLOSED_LOOP_READ_TOOL_NAMES,
        ...CLOSED_LOOP_READ_TOOL_NAMES,
      ]) {
        expect(
          RequestGate.getChallenge({
            credential: readOnlyCred,
            body: {
              jsonrpc: "2.0",
              id: 1,
              method: "tools/call",
              params: { name: readTool, arguments: {} },
            },
            tools: allTools,
          }),
        ).toBeNull();
      }
    });

    it("rejects write closed-loop tools for a read-only OAuth credential inside resolveClosedLoopContext", async () => {
      const readOnlyCred: McpCredential = makeOAuthCredential({
        scopes: [McpOAuthScope.Read],
      });

      await expect(
        executeClosedLoopTool(
          "confirm_or_dismiss_insight",
          {
            insightId: INSIGHT_ID.toString(),
            verdict: AIInsightHumanVerdict.Confirmed,
          },
          readOnlyCred,
        ),
      ).rejects.toMatchObject({
        statusCode: 403,
        message: expect.stringContaining("read-only"),
      });
    });

    it("oneuptime_call_read_tool allows read-only closed-loop tools and refuses all 5 mutating closed-loop tools", async () => {
      const allTools: Array<McpToolInfo> = generateAllTools();
      const [clientTransport, serverTransport]: [
        InMemoryTransport,
        InMemoryTransport,
      ] = InMemoryTransport.createLinkedPair();

      const outcomesPayload: AiOutcomes = {
        windowStart: "2026-09-14T00:00:00.000Z",
        windowEnd: "2026-12-07T00:00:00.000Z",
        pages: {
          resolvedByAi: 3,
          recoveredOnItsOwn: 1,
          handledByPerson: 2,
          handedOff: 1,
          holdTimeRanOut: 0,
          pageNowPressed: 0,
          holding: 0,
        },
        remediationFixes: {
          verified: 4,
          failed: 0,
          pending: 1,
          skipped: 0,
        },
        pullRequestFixes: {
          verified: 2,
          regressed: 0,
          watching: 1,
          awaitingDeploy: 0,
          unverifiable: 0,
        },
        rootCauses: {
          confirmed: 5,
          partial: 1,
          wrong: 0,
          judgedByPeople: 6,
          completed: 8,
        },
        dataSecurity: null,
        models: null,
        weeks: [],
        isPartial: false,
      };

      jest.spyOn(UserService, "isUserBlocked").mockResolvedValue(false);
      jest.spyOn(ProjectService, "isProjectBlocked").mockResolvedValue(false);
      jest
        .spyOn(AccessTokenService, "getUserGlobalAccessPermission")
        .mockResolvedValue(makeGlobalAccess([PROJECT_A_ID]));
      jest
        .spyOn(AccessTokenService, "getUserTenantAccessPermission")
        .mockResolvedValue(
          makeTenantAccess(PROJECT_A_ID, [
            makePermissionRow(Permission.ProjectMember),
          ]),
        );
      jest
        .spyOn(TeamMemberService, "getTeamIdsForUser")
        .mockResolvedValue([TEAM_ID]);
      jest
        .spyOn(CallerPlan, "withPlan")
        .mockImplementation(async (p: DatabaseCommonInteractionProps) => {
          return { ...p, currentPlan: PlanType.Enterprise };
        });
      jest.spyOn(AiOutcomesReader, "read").mockResolvedValue(outcomesPayload);

      const mcpServer: McpServer = createMCPServerInstance();
      registerToolHandlers(
        mcpServer,
        allTools,
        makeOAuthCredential({ scopes: [McpOAuthScope.Read] }),
      );
      await mcpServer.connect(serverTransport);

      const client: Client = new Client({
        name: "call-read-tool-closed-loop-test",
        version: "1.0.0",
      });
      await client.connect(clientTransport);

      try {
        const readResult: {
          isError?: boolean;
          structuredContent?: Record<string, unknown>;
        } = (await client.callTool({
          name: CALL_READ_TOOL_NAME,
          arguments: {
            tool: "get_ai_outcomes",
            arguments: {},
          },
        })) as {
          isError?: boolean;
          structuredContent?: Record<string, unknown>;
        };
        expect(readResult.isError).not.toBe(true);
        expect(readResult.structuredContent?.["tool"]).toBe("get_ai_outcomes");

        for (const writeTool of CLOSED_LOOP_WRITE_TOOL_NAMES) {
          const writeResult: {
            isError?: boolean;
            content: Array<{ text?: string }>;
          } = (await client.callTool({
            name: CALL_READ_TOOL_NAME,
            arguments: {
              tool: writeTool,
              arguments: {},
            },
          })) as { isError?: boolean; content: Array<{ text?: string }> };

          expect(writeResult.isError).toBe(true);
          expect(writeResult.content[0]?.text).toContain("read-only");
        }
      } finally {
        await client.close();
        await mcpServer.close();
      }
    });
  });

  /*
   * -------------------------------------------------------------------------
   * 3. Context resolution, tenant isolation, non-root, and argument guards
   * -------------------------------------------------------------------------
   */
  describe("context resolution, tenant pinning, and non-root invariants", () => {
    it("rejects missing credential with 401", async () => {
      await expect(
        resolveClosedLoopContext(McpCredentialUtil.none(), "read"),
      ).rejects.toMatchObject({ statusCode: 401 });
    });

    it("pins OAuth context to grant.projectId and strips masterAdmin even if user.isMasterAdmin is true", async () => {
      jest.spyOn(UserService, "isUserBlocked").mockResolvedValue(false);
      jest.spyOn(ProjectService, "isProjectBlocked").mockResolvedValue(false);
      jest
        .spyOn(AccessTokenService, "getUserGlobalAccessPermission")
        .mockResolvedValue(makeGlobalAccess([PROJECT_A_ID, PROJECT_B_ID]));
      jest
        .spyOn(AccessTokenService, "getUserTenantAccessPermission")
        .mockResolvedValue(
          makeTenantAccess(PROJECT_A_ID, [
            makePermissionRow(Permission.ProjectOwner),
          ]),
        );
      jest
        .spyOn(TeamMemberService, "getTeamIdsForUser")
        .mockResolvedValue([TEAM_ID]);
      jest
        .spyOn(CallerPlan, "withPlan")
        .mockImplementation(async (p: DatabaseCommonInteractionProps) => {
          return { ...p, currentPlan: PlanType.Enterprise };
        });

      const ctx: ClosedLoopToolContext = await resolveClosedLoopContext(
        makeOAuthCredential({
          projectId: PROJECT_A_ID,
          isMasterAdmin: true,
          scopes: [McpOAuthScope.Read, McpOAuthScope.Write],
        }),
        "write",
      );

      expect(ctx.projectId.toString()).toBe(PROJECT_A_ID.toString());
      expect(ctx.props.tenantId?.toString()).toBe(PROJECT_A_ID.toString());
      expect(ctx.props.isRoot).toBeUndefined();
      expect(ctx.props.isMasterAdmin).toBe(false);
      expect(ctx.props.isReadOnlyCredential).toBe(false);
      expect(
        ctx.props.userGlobalAccessPermission?.projectIds.map((id: ObjectID) => {
          return id.toString();
        }),
      ).toEqual([PROJECT_A_ID.toString()]);
      expect(
        ctx.props.userTeamIds?.map((id: ObjectID) => {
          return id.toString();
        }),
      ).toEqual([TEAM_ID.toString()]);
    });

    it("rejects blocked OAuth user (401), blocked project (403), and revoked project membership (401)", async () => {
      jest.spyOn(UserService, "isUserBlocked").mockResolvedValueOnce(true);
      await expect(
        resolveClosedLoopContext(makeOAuthCredential(), "read"),
      ).rejects.toMatchObject({ statusCode: 401 });

      jest.spyOn(UserService, "isUserBlocked").mockResolvedValue(false);
      jest
        .spyOn(ProjectService, "isProjectBlocked")
        .mockResolvedValueOnce(true);
      await expect(
        resolveClosedLoopContext(makeOAuthCredential(), "read"),
      ).rejects.toMatchObject({ statusCode: 403 });

      jest.spyOn(ProjectService, "isProjectBlocked").mockResolvedValue(false);
      jest
        .spyOn(AccessTokenService, "getUserGlobalAccessPermission")
        .mockResolvedValue(makeGlobalAccess([PROJECT_A_ID]));
      jest
        .spyOn(AccessTokenService, "getUserTenantAccessPermission")
        .mockResolvedValueOnce(null);
      jest.spyOn(TeamMemberService, "getTeamIdsForUser").mockResolvedValue([]);

      await expect(
        resolveClosedLoopContext(makeOAuthCredential(), "read"),
      ).rejects.toMatchObject({ statusCode: 401 });
    });

    it("resolves project API keys and rejects malformed (401), unknown (401), blocked (403), and plan-cutoff (402) keys", async () => {
      await expect(
        resolveClosedLoopContext(
          McpCredentialUtil.fromApiKey("not-a-uuid"),
          "read",
        ),
      ).rejects.toMatchObject({ statusCode: 401 });

      jest.spyOn(ApiKeyService, "findApiKey").mockResolvedValueOnce(null);
      await expect(
        resolveClosedLoopContext(
          McpCredentialUtil.fromApiKey(API_KEY_UUID),
          "read",
        ),
      ).rejects.toMatchObject({ statusCode: 401 });

      jest.spyOn(ApiKeyService, "findApiKey").mockResolvedValue({
        id: API_KEY_ID,
        projectId: PROJECT_A_ID,
        name: "CI Key",
      });
      jest
        .spyOn(ProjectService, "isProjectBlocked")
        .mockResolvedValueOnce(true);
      await expect(
        resolveClosedLoopContext(
          McpCredentialUtil.fromApiKey(API_KEY_UUID),
          "read",
        ),
      ).rejects.toMatchObject({ statusCode: 403 });

      jest.spyOn(ProjectService, "isProjectBlocked").mockResolvedValue(false);
      jest
        .spyOn(PlanCutoffCredentialAccess, "getRefusal")
        .mockResolvedValueOnce(
          new PaymentRequiredException("API key disabled on current plan."),
        );
      await expect(
        resolveClosedLoopContext(
          McpCredentialUtil.fromApiKey(API_KEY_UUID),
          "read",
        ),
      ).rejects.toMatchObject({ statusCode: 402 });

      jest
        .spyOn(PlanCutoffCredentialAccess, "getRefusal")
        .mockResolvedValue(null);
      jest
        .spyOn(APIKeyAccessPermission, "getDefaultApiGlobalPermission")
        .mockResolvedValue(makeGlobalAccess([PROJECT_A_ID]));
      jest
        .spyOn(APIKeyAccessPermission, "getApiTenantAccessPermission")
        .mockResolvedValue(
          makeTenantAccess(PROJECT_A_ID, [
            makePermissionRow(Permission.ProjectAdmin),
          ]),
        );
      jest.spyOn(ApiKeyService, "markUsed").mockResolvedValue();
      jest
        .spyOn(CallerPlan, "withPlan")
        .mockImplementation(async (p: DatabaseCommonInteractionProps) => {
          return { ...p, currentPlan: PlanType.Scale };
        });

      const apiCtx: ClosedLoopToolContext = await resolveClosedLoopContext(
        McpCredentialUtil.fromApiKey(API_KEY_UUID),
        "write",
      );
      expect(apiCtx.projectId.toString()).toBe(PROJECT_A_ID.toString());
      expect(apiCtx.props.userType).toBe(UserType.API);
      expect(apiCtx.props.isReadOnlyCredential).toBe(false);
    });

    it("assertScopedClosedLoopContext blocks root, masterAdmin, multi-tenant, mismatched tenantId, and mode mismatch", () => {
      expect(() => {
        assertScopedClosedLoopContext(
          makeScopedContext({ isRoot: true, isReadOnlyCredential: true }),
          "read",
        );
      }).toThrow(OneUptimeApiError);

      expect(() => {
        assertScopedClosedLoopContext(
          makeScopedContext({
            isMasterAdmin: true,
            isReadOnlyCredential: true,
          }),
          "read",
        );
      }).toThrow(OneUptimeApiError);

      expect(() => {
        assertScopedClosedLoopContext(
          makeScopedContext({
            isMultiTenantRequest: true,
            isReadOnlyCredential: true,
          }),
          "read",
        );
      }).toThrow(OneUptimeApiError);

      expect(() => {
        assertScopedClosedLoopContext(
          makeScopedContext({
            projectId: PROJECT_A_ID,
            tenantId: PROJECT_B_ID,
            isReadOnlyCredential: true,
          }),
          "read",
        );
      }).toThrow(OneUptimeApiError);

      expect(() => {
        assertScopedClosedLoopContext(
          makeScopedContext({ isReadOnlyCredential: false }),
          "read",
        );
      }).toThrow(OneUptimeApiError);

      expect(() => {
        assertScopedClosedLoopContext(
          makeScopedContext({ isReadOnlyCredential: true }),
          "write",
        );
      }).toThrow(OneUptimeApiError);
    });

    it("rejects unexpected arguments with 400", async () => {
      const ctx: ClosedLoopToolContext = makeScopedContext({
        isReadOnlyCredential: true,
      });

      await expect(
        executeClosedLoopTool(
          "list_ai_insights",
          { projectId: PROJECT_B_ID.toString() },
          McpCredentialUtil.none(),
          { ctx },
        ),
      ).rejects.toMatchObject({
        statusCode: 400,
        message: expect.stringContaining("projectId"),
      });
    });
  });

  /*
   * -------------------------------------------------------------------------
   * 4. Read Tools: list_ai_insights, list_code_tasks, list_auto_remediation_suggestions, get_ai_outcomes
   * -------------------------------------------------------------------------
   */
  describe("read tools", () => {
    it("list_ai_insights enforces AIRunOutputReadFilter on triageAiRunId & fixAiRunId, passes non-root props, and redacts secrets", async () => {
      const ctx: ClosedLoopToolContext = makeScopedContext({
        isReadOnlyCredential: true,
      });

      const filterSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
        AIRunOutputReadFilter,
        "applyToRunKey",
      );

      const row: AIInsight = new AIInsight();
      row._id = INSIGHT_ID.toString();
      row.id = INSIGHT_ID;
      row.title = `Deploy regression leaking token ${DUMMY_SECRET_TOKEN}`;
      row.insightType = AIInsightType.DeployRegression;
      row.status = AIInsightStatus.ActionRequired;
      row.severity = AIInsightSeverity.High;
      row.serviceName = "checkout-api";
      row.telemetryServiceId = SERVICE_ID;
      row.occurrenceCount = 7;
      row.triageAiRunId = AI_RUN_ID;
      row.triageSummaryMarkdown = `Observed failure using ${DUMMY_SECRET_TOKEN}`;
      row.detailMarkdown = `Detailed evidence containing ${DUMMY_SECRET_TOKEN}`;
      row.evidence = {
        rawHeader: `Bearer ${DUMMY_SECRET_TOKEN}`,
      } as never;
      row.firstSeenAt = new Date("2026-12-06T10:00:00.000Z");
      row.lastSeenAt = new Date("2026-12-07T10:00:00.000Z");

      const findSpy: ReturnType<typeof jest.spyOn> = jest
        .spyOn(AIInsightService, "findBy")
        .mockResolvedValue([row]);
      jest
        .spyOn(AIInsightService, "countBy")
        .mockResolvedValue(new PositiveNumber(1));

      const result: JSONObject = await executeClosedLoopTool(
        "list_ai_insights",
        {
          insightId: INSIGHT_ID.toString(),
          severity: AIInsightSeverity.High,
        },
        McpCredentialUtil.none(),
        { ctx, dashboardBaseUrl: DASHBOARD_BASE },
      );

      expect(filterSpy).toHaveBeenCalledWith(
        expect.objectContaining({
          modelType: AIInsight,
          column: "triageAiRunId",
        }),
      );
      expect(filterSpy).toHaveBeenCalledWith(
        expect.objectContaining({
          modelType: AIInsight,
          column: "fixAiRunId",
        }),
      );

      expect(findSpy).toHaveBeenCalledWith(
        expect.objectContaining({
          props: expect.objectContaining({
            tenantId: PROJECT_A_ID,
            isReadOnlyCredential: true,
          }),
        }),
      );
      const firstFindCall: { props: DatabaseCommonInteractionProps } = findSpy
        .mock.calls[0]?.[0] as {
        props: DatabaseCommonInteractionProps;
      };
      expect(firstFindCall.props.isRoot).toBeUndefined();

      const serialized: string = JSON.stringify(result);
      expect(serialized).not.toContain(DUMMY_SECRET_TOKEN);
      expect(result["redactionCount"]).toBeGreaterThanOrEqual(3);
      expect(result["returnedCount"]).toBe(1);
      expect(((result["insights"] as Array<JSONObject>)[0] || {})["url"]).toBe(
        `${DASHBOARD_BASE}/${PROJECT_A_ID.toString()}/ai/insights/${INSIGHT_ID.toString()}`,
      );
    });

    it("list_ai_insights propagates RBAC denial as 403", async () => {
      const ctx: ClosedLoopToolContext = makeScopedContext({
        permissions: [makePermissionRow(Permission.ReadProjectIncident)],
        isReadOnlyCredential: true,
      });

      jest
        .spyOn(AIInsightService, "findBy")
        .mockRejectedValue(
          new NotAuthorizedException("ProjectViewer cannot read AIInsight."),
        );
      jest
        .spyOn(AIInsightService, "countBy")
        .mockResolvedValue(new PositiveNumber(0));

      await expect(
        executeClosedLoopTool(
          "list_ai_insights",
          {},
          McpCredentialUtil.none(),
          {
            ctx,
          },
        ),
      ).rejects.toMatchObject({ statusCode: 403 });
    });

    it("list_code_tasks enforces CodeTaskAccess, AIRunOutputReadFilter.applyToRunRow, and redacts summary text", async () => {
      const ctx: ClosedLoopToolContext = makeScopedContext({
        isReadOnlyCredential: true,
      });

      jest
        .spyOn(CodeTaskAccess, "readReadableRepositoryIds")
        .mockResolvedValue([REPO_ID]);
      jest
        .spyOn(CodeTaskAccess, "mayReadTasksWithoutRepository")
        .mockReturnValue(false);

      const filterSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
        AIRunOutputReadFilter,
        "applyToRunRow",
      );

      const runRow: AIRun = new AIRun();
      runRow._id = TASK_ID.toString();
      runRow.id = TASK_ID;

      jest.spyOn(AIRunService, "findBy").mockResolvedValue([runRow]);
      jest
        .spyOn(AIRunService, "countBy")
        .mockResolvedValue(new PositiveNumber(1));

      const summary: CodeTaskSummaryJSON = {
        id: TASK_ID.toString(),
        taskNumber: 42,
        title: `Fix auth leak ${DUMMY_SECRET_TOKEN}`,
        recipe: "CodeRequest",
        state: CodeTaskState.Done,
        isQueued: false,
        createdAt: "2026-12-07T09:00:00.000Z",
        lastActivityAt: "2026-12-07T09:15:00.000Z",
        codeRepositoryId: REPO_ID.toString(),
        turnCount: 2,
        latestReply: `Rotated token ${DUMMY_SECRET_TOKEN}`,
        origin: {
          type: CodeTaskOriginType.Incident,
          label: `INC-9 leaked ${DUMMY_SECRET_TOKEN}`,
          recordId: INCIDENT_ID.toString(),
        },
        pullRequest: {
          number: 108,
          title: `PR scrubbing ${DUMMY_SECRET_TOKEN}`,
          url: "https://github.com/org/repo/pull/108",
          state: "open",
        },
      };

      jest.spyOn(CodeTaskPresenter, "summarize").mockResolvedValue([summary]);

      const result: JSONObject = await executeClosedLoopTool(
        "list_code_tasks",
        {},
        McpCredentialUtil.none(),
        { ctx, dashboardBaseUrl: DASHBOARD_BASE },
      );

      expect(filterSpy).toHaveBeenCalledTimes(1);
      expect(result["returnedCount"]).toBe(1);
      expect(result["totalCount"]).toBe(1);
      expect(result["redactionCount"]).toBeGreaterThanOrEqual(4);
      expect(JSON.stringify(result)).not.toContain(DUMMY_SECRET_TOKEN);
    });

    it("list_code_tasks uses CodeTaskListQuery when filtered and re-applies AIRunOutputReadFilter on row fetch", async () => {
      const ctx: ClosedLoopToolContext = makeScopedContext({
        isReadOnlyCredential: true,
      });

      const repo: CodeRepository = new CodeRepository();
      repo._id = REPO_ID.toString();
      repo.id = REPO_ID;
      jest
        .spyOn(CodeTaskAccess, "getReadableRepository")
        .mockResolvedValue(repo);

      const pageSpy: ReturnType<typeof jest.spyOn> = jest
        .spyOn(CodeTaskListQuery, "readPage")
        .mockResolvedValue([TASK_ID.toString()]);
      jest.spyOn(CodeTaskListQuery, "readCounts").mockResolvedValue({
        [CodeTaskListFilter.All]: 3,
        [CodeTaskListFilter.InProgress]: 1,
        [CodeTaskListFilter.WaitingForYou]: 0,
        [CodeTaskListFilter.PullRequestOpen]: 1,
        [CodeTaskListFilter.Failed]: 0,
        [CodeTaskListFilter.Done]: 1,
      });

      const filterSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
        AIRunOutputReadFilter,
        "applyToRunRow",
      );

      const runRow: AIRun = new AIRun();
      runRow._id = TASK_ID.toString();
      runRow.id = TASK_ID;
      jest.spyOn(AIRunService, "findBy").mockResolvedValue([runRow]);
      jest.spyOn(CodeTaskPresenter, "summarize").mockResolvedValue([
        {
          id: TASK_ID.toString(),
          title: "Fix checkout retry",
          recipe: "CodeRequest",
          state: CodeTaskState.Working,
          isQueued: false,
          createdAt: "2026-12-07T09:00:00.000Z",
          lastActivityAt: "2026-12-07T09:01:00.000Z",
          turnCount: 1,
          origin: { type: CodeTaskOriginType.Request, label: "Request" },
        },
      ]);

      const result: JSONObject = await executeClosedLoopTool(
        "list_code_tasks",
        {
          repositoryId: REPO_ID.toString(),
          filter: CodeTaskListFilter.InProgress,
          search: "checkout",
        },
        McpCredentialUtil.none(),
        { ctx },
      );

      expect(pageSpy).toHaveBeenCalledWith(
        expect.objectContaining({
          projectId: PROJECT_A_ID,
          repositoryIds: [REPO_ID],
          filter: CodeTaskListFilter.InProgress,
          search: "checkout",
        }),
      );
      // Called once for baseQuery and once again on the ID fetch for defense in depth.
      expect(filterSpy).toHaveBeenCalledTimes(2);
      expect(result["returnedCount"]).toBe(1);
      expect(result["totalCount"]).toBe(1);
    });

    it("list_code_tasks returns empty without querying AIRunService when caller has no readable repositories", async () => {
      const ctx: ClosedLoopToolContext = makeScopedContext({
        isReadOnlyCredential: true,
      });

      jest
        .spyOn(CodeTaskAccess, "readReadableRepositoryIds")
        .mockResolvedValue([]);
      jest
        .spyOn(CodeTaskAccess, "mayReadTasksWithoutRepository")
        .mockReturnValue(false);
      const aiRunSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
        AIRunService,
        "findBy",
      );

      const result: JSONObject = await executeClosedLoopTool(
        "list_code_tasks",
        {},
        McpCredentialUtil.none(),
        { ctx },
      );

      expect(aiRunSpy).not.toHaveBeenCalled();
      expect(result["returnedCount"]).toBe(0);
      expect(result["tasks"]).toEqual([]);
    });

    it("list_auto_remediation_suggestions hides private/unreadable incidents and alerts without querying suggestions", async () => {
      const ctx: ClosedLoopToolContext = makeScopedContext({
        isReadOnlyCredential: true,
      });

      const suggestionSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
        AutoRemediationSuggestionService,
        "findBy",
      );

      jest.spyOn(IncidentService, "findOneBy").mockResolvedValueOnce(null);
      const incRes: JSONObject = await executeClosedLoopTool(
        "list_auto_remediation_suggestions",
        { incidentId: INCIDENT_ID.toString() },
        McpCredentialUtil.none(),
        { ctx },
      );
      expect(incRes["returnedCount"]).toBe(0);
      expect(incRes["suggestions"]).toEqual([]);
      expect(suggestionSpy).not.toHaveBeenCalled();

      jest.spyOn(AlertService, "findOneBy").mockResolvedValueOnce(null);
      const alertRes: JSONObject = await executeClosedLoopTool(
        "list_auto_remediation_suggestions",
        { alertId: ALERT_ID.toString() },
        McpCredentialUtil.none(),
        { ctx },
      );
      expect(alertRes["returnedCount"]).toBe(0);
      expect(alertRes["suggestions"]).toEqual([]);
      expect(suggestionSpy).not.toHaveBeenCalled();
    });

    it("list_auto_remediation_suggestions applies AIRunOutputReadFilter on aiRunId, passes non-root props, and redacts commandPlan", async () => {
      const ctx: ClosedLoopToolContext = makeScopedContext({
        isReadOnlyCredential: true,
      });

      const inc: Incident = new Incident();
      inc._id = INCIDENT_ID.toString();
      jest.spyOn(IncidentService, "findOneBy").mockResolvedValue(inc);

      const filterSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
        AIRunOutputReadFilter,
        "applyToRunKey",
      );

      const suggestion: AutoRemediationSuggestion =
        new AutoRemediationSuggestion();
      suggestion._id = SUGGESTION_ID.toString();
      suggestion.id = SUGGESTION_ID;
      suggestion.incidentId = INCIDENT_ID;
      suggestion.aiRunId = AI_RUN_ID;
      suggestion.status = AutoRemediationSuggestionStatus.Suggested;
      suggestion.executionMode = AutoRemediationExecutionMode.Suggest;
      suggestion.suggestionType = AutoRemediationSuggestionType.CommandPlan;
      suggestion.verificationStatus = AutoRemediationVerificationStatus.Pending;
      suggestion.rationaleMarkdown = `Restart pods after leak ${DUMMY_SECRET_TOKEN}`;
      suggestion.commandPlan = {
        command: `kubectl set env deploy/api TOKEN=${DUMMY_SECRET_TOKEN}`,
      };
      suggestion.createdAt = new Date("2026-12-07T08:00:00.000Z");

      const findSpy: ReturnType<typeof jest.spyOn> = jest
        .spyOn(AutoRemediationSuggestionService, "findBy")
        .mockResolvedValue([suggestion]);
      jest
        .spyOn(AutoRemediationSuggestionService, "countBy")
        .mockResolvedValue(new PositiveNumber(1));

      const result: JSONObject = await executeClosedLoopTool(
        "list_auto_remediation_suggestions",
        {
          incidentId: INCIDENT_ID.toString(),
          status: AutoRemediationSuggestionStatus.Suggested,
        },
        McpCredentialUtil.none(),
        { ctx, dashboardBaseUrl: DASHBOARD_BASE },
      );

      expect(filterSpy).toHaveBeenCalledWith(
        expect.objectContaining({
          modelType: AutoRemediationSuggestion,
          column: "aiRunId",
        }),
      );
      const firstSuggestionCall: { props: DatabaseCommonInteractionProps } =
        findSpy.mock.calls[0]?.[0] as {
          props: DatabaseCommonInteractionProps;
        };
      expect(firstSuggestionCall.props.isRoot).toBeUndefined();
      expect(result["returnedCount"]).toBe(1);
      expect(result["redactionCount"]).toBeGreaterThanOrEqual(2);
      expect(JSON.stringify(result)).not.toContain(DUMMY_SECRET_TOKEN);
    });

    it("get_ai_outcomes reads 12-week summary and validates/redacts outcome drill-down records", async () => {
      const ctx: ClosedLoopToolContext = makeScopedContext({
        isReadOnlyCredential: true,
      });

      const summaryPayload: AiOutcomes = {
        windowStart: "2026-09-14T00:00:00.000Z",
        windowEnd: "2026-12-07T00:00:00.000Z",
        pages: {
          resolvedByAi: 5,
          recoveredOnItsOwn: 1,
          handledByPerson: 2,
          handedOff: 1,
          holdTimeRanOut: 0,
          pageNowPressed: 0,
          holding: 0,
        },
        remediationFixes: {
          verified: 3,
          failed: 0,
          pending: 1,
          skipped: 0,
        },
        pullRequestFixes: {
          verified: 3,
          regressed: 0,
          watching: 1,
          awaitingDeploy: 0,
          unverifiable: 0,
        },
        rootCauses: {
          confirmed: 4,
          partial: 1,
          wrong: 0,
          judgedByPeople: 5,
          completed: 7,
        },
        dataSecurity: null,
        models: null,
        weeks: [],
        isPartial: false,
      };

      const readSpy: ReturnType<typeof jest.spyOn> = jest
        .spyOn(AiOutcomesReader, "read")
        .mockResolvedValue(summaryPayload);

      const summaryRes: JSONObject = await executeClosedLoopTool(
        "get_ai_outcomes",
        {},
        McpCredentialUtil.none(),
        { ctx, dashboardBaseUrl: DASHBOARD_BASE },
      );
      expect(readSpy).toHaveBeenCalledWith({
        projectId: PROJECT_A_ID,
        props: expect.objectContaining({ tenantId: PROJECT_A_ID }),
      });
      expect(summaryRes["success"]).toBe(true);
      expect(summaryRes["outcomes"]).toEqual(summaryPayload);

      // Partial drill-down rejected with 400
      await expect(
        executeClosedLoopTool(
          "get_ai_outcomes",
          { part: AiOutcomesPart.RemediationFixes },
          McpCredentialUtil.none(),
          { ctx },
        ),
      ).rejects.toMatchObject({ statusCode: 400 });

      // Invalid outcome for part rejected with 400
      await expect(
        executeClosedLoopTool(
          "get_ai_outcomes",
          {
            part: AiOutcomesPart.RemediationFixes,
            outcome: "notARealOutcome",
          },
          McpCredentialUtil.none(),
          { ctx },
        ),
      ).rejects.toMatchObject({ statusCode: 400 });

      // Valid drill-down redacts secrets
      const drilldown: AiOutcomesRecords = {
        part: AiOutcomesPart.RemediationFixes,
        outcome: "verified",
        total: 1,
        nextSkip: null,
        records: [
          {
            id: SUGGESTION_ID.toString(),
            at: "2026-12-07T07:00:00.000Z",
            summary: `Auto-remediation fixed leak ${DUMMY_SECRET_TOKEN}`,
            subject: {
              kind: "incident",
              id: INCIDENT_ID.toString(),
              title: `Incident with ${DUMMY_SECRET_TOKEN}`,
            },
          },
        ],
      };

      jest.spyOn(AiOutcomesReader, "readRecords").mockResolvedValue(drilldown);

      const recordsRes: JSONObject = await executeClosedLoopTool(
        "get_ai_outcomes",
        {
          part: AiOutcomesPart.RemediationFixes,
          outcome: "verified",
          limit: 10,
        },
        McpCredentialUtil.none(),
        { ctx },
      );
      expect(recordsRes["returnedCount"]).toBe(1);
      expect(recordsRes["redactionCount"]).toBeGreaterThanOrEqual(2);
      expect(JSON.stringify(recordsRes)).not.toContain(DUMMY_SECRET_TOKEN);
    });
  });

  /*
   * -------------------------------------------------------------------------
   * 5. Write Tools: record_deployment, trigger_runbook, trigger_workflow, confirm_or_dismiss_insight, start_code_task
   * -------------------------------------------------------------------------
   */
  describe("write tools", () => {
    it("record_deployment creates a ChangeEvent pinned to projectId, strips oneuptime.* attributes, clamps old time, and enforces RBAC", async () => {
      const ctx: ClosedLoopToolContext = makeScopedContext();

      jest
        .spyOn(ServerProducts, "assertRecordTableIsOn")
        .mockResolvedValue(undefined);

      const service: Service = new Service();
      service._id = SERVICE_ID.toString();
      service.id = SERVICE_ID;
      service.name = "checkout-api";
      jest.spyOn(ServiceService, "findOneBy").mockResolvedValue(service);

      const createSpy: ReturnType<typeof jest.spyOn> = jest
        .spyOn(ChangeEventService, "create")
        .mockImplementation(async ({ data }: { data: ChangeEvent }) => {
          return data;
        });

      const result: JSONObject = await executeClosedLoopTool(
        "record_deployment",
        {
          serviceId: SERVICE_ID.toString(),
          version: "v2.4.1",
          commitSha: "abc1234",
          environment: "production",
          time: "2020-01-01T00:00:00.000Z",
          attributes: {
            "oneuptime.change.source": "spoofed",
            "deploy.region": "us-east-1",
          },
        },
        McpCredentialUtil.none(),
        { ctx, dashboardBaseUrl: DASHBOARD_BASE },
      );

      expect(createSpy).toHaveBeenCalledTimes(1);
      const firstCreateCall: {
        data: ChangeEvent;
        props: DatabaseCommonInteractionProps;
      } = createSpy.mock.calls[0]![0] as {
        data: ChangeEvent;
        props: DatabaseCommonInteractionProps;
      };
      const created: ChangeEvent = firstCreateCall.data;
      const attrs: JSONObject = created.attributes as JSONObject;
      expect(created.projectId?.toString()).toBe(PROJECT_A_ID.toString());
      expect(created.primaryEntityId?.toString()).toBe(SERVICE_ID.toString());
      expect(created.eventType).toBe(ChangeEventType.Deployment);
      expect(attrs[ChangeEventAttribute.Source]).toBe(ChangeEventSource.Api);
      expect(attrs["deploy.region"]).toBe("us-east-1");
      expect(attrs["oneuptime.original_time"]).toBeDefined();
      expect(firstCreateCall.props.isRoot).toBeUndefined();
      expect(result["serviceMatched"]).toBe(true);
      expect(result["title"]).toBe("Deploy v2.4.1");

      // Cross-tenant / missing serviceId returns 404
      jest.spyOn(ServiceService, "findOneBy").mockResolvedValueOnce(null);
      await expect(
        executeClosedLoopTool(
          "record_deployment",
          { serviceId: SERVICE_ID.toString(), version: "v2.4.2" },
          McpCredentialUtil.none(),
          { ctx },
        ),
      ).rejects.toMatchObject({ statusCode: 404 });

      // Missing title and version returns 400
      await expect(
        executeClosedLoopTool(
          "record_deployment",
          { environment: "production" },
          McpCredentialUtil.none(),
          { ctx },
        ),
      ).rejects.toMatchObject({ statusCode: 400 });

      // Viewer RBAC denial propagates 403
      jest
        .spyOn(ChangeEventService, "create")
        .mockRejectedValueOnce(
          new NotAuthorizedException("Insufficient permissions."),
        );
      await expect(
        executeClosedLoopTool(
          "record_deployment",
          { title: "Deploy v2.4.3" },
          McpCredentialUtil.none(),
          { ctx },
        ),
      ).rejects.toMatchObject({ statusCode: 403 });
    });

    it("trigger_runbook enforces RBAC, tenant scoping, inputs validation, private incident guard, and marks Failed on enqueue error", async () => {
      const ctx: ClosedLoopToolContext = makeScopedContext({
        permissions: [makePermissionRow(Permission.ProjectMember)],
      });

      jest
        .spyOn(ServerProducts, "assertProductIsOn")
        .mockResolvedValue(undefined);

      const runbook: Runbook = new Runbook();
      runbook._id = RUNBOOK_ID.toString();
      runbook.id = RUNBOOK_ID;
      runbook.projectId = PROJECT_A_ID;
      runbook.name = "Restart Checkout Pods";
      runbook.isEnabled = true;
      runbook.steps = [
        {
          id: "step-1",
          name: "Restart",
          stepType: RunbookStepType.Manual,
        },
      ] as never;

      jest.spyOn(RunbookService, "findOneById").mockResolvedValue(runbook);
      jest
        .spyOn(RunbookRunAccess, "assertMayStart")
        .mockResolvedValue(undefined);

      const inc: Incident = new Incident();
      inc._id = INCIDENT_ID.toString();
      inc.projectId = PROJECT_A_ID;
      inc.isPrivate = false;
      jest.spyOn(IncidentService, "findOneBy").mockResolvedValue(inc);

      const maint: ScheduledMaintenance = new ScheduledMaintenance();
      maint._id = MAINTENANCE_ID.toString();
      jest
        .spyOn(ScheduledMaintenanceService, "findOneBy")
        .mockResolvedValue(maint);

      const privateGuardSpy: ReturnType<typeof jest.spyOn> = jest
        .spyOn(RunbookPrivateRecordAccess, "assertMayStartFor")
        .mockResolvedValue(undefined);

      const createdExec: RunbookExecution = new RunbookExecution();
      createdExec._id = EXECUTION_ID.toString();
      createdExec.id = EXECUTION_ID;
      createdExec.status = RunbookExecutionStatus.Scheduled;
      jest
        .spyOn(RunbookExecutionService, "create")
        .mockResolvedValue(createdExec);

      const queueSpy: ReturnType<typeof jest.spyOn> = jest
        .spyOn(QueueRunbook, "addExecutionToQueue")
        .mockResolvedValue(undefined);

      const result: JSONObject = await executeClosedLoopTool(
        "trigger_runbook",
        {
          runbookId: RUNBOOK_ID.toString(),
          incidentId: INCIDENT_ID.toString(),
          scheduledMaintenanceId: MAINTENANCE_ID.toString(),
          inputs: { namespace: "prod" },
        },
        McpCredentialUtil.none(),
        { ctx, dashboardBaseUrl: DASHBOARD_BASE },
      );

      expect(privateGuardSpy).toHaveBeenCalledWith(
        expect.objectContaining({
          incidentId: INCIDENT_ID,
          readIncident: inc,
        }),
      );
      expect(queueSpy).toHaveBeenCalledWith({
        runbookExecutionId: EXECUTION_ID,
      });
      expect(result["runbookExecutionId"]).toBe(EXECUTION_ID.toString());
      expect(result["status"]).toBe(RunbookExecutionStatus.Scheduled);

      // Enqueue failure marks execution Failed with RUNBOOK_RUN_NOT_QUEUED_REASON
      const updateSpy: ReturnType<typeof jest.spyOn> = jest
        .spyOn(RunbookExecutionService, "updateOneById")
        .mockResolvedValue(undefined as never);
      queueSpy.mockRejectedValueOnce(new Error("Redis unavailable"));

      await expect(
        executeClosedLoopTool(
          "trigger_runbook",
          { runbookId: RUNBOOK_ID.toString() },
          McpCredentialUtil.none(),
          { ctx },
        ),
      ).rejects.toMatchObject({ statusCode: 500 });

      expect(updateSpy).toHaveBeenCalledWith(
        expect.objectContaining({
          id: EXECUTION_ID,
          data: expect.objectContaining({
            status: RunbookExecutionStatus.Failed,
            failureReason: RUNBOOK_RUN_NOT_QUEUED_REASON,
          }),
        }),
      );

      // Cross-tenant runbook rejected with 404
      const otherProjectRunbook: Runbook = new Runbook();
      otherProjectRunbook._id = RUNBOOK_ID.toString();
      otherProjectRunbook.projectId = PROJECT_B_ID;
      jest
        .spyOn(RunbookService, "findOneById")
        .mockResolvedValueOnce(otherProjectRunbook);

      await expect(
        executeClosedLoopTool(
          "trigger_runbook",
          { runbookId: RUNBOOK_ID.toString() },
          McpCredentialUtil.none(),
          { ctx },
        ),
      ).rejects.toMatchObject({ statusCode: 404 });

      // Disabled runbook rejected with 400
      const disabledRunbook: Runbook = new Runbook();
      disabledRunbook._id = RUNBOOK_ID.toString();
      disabledRunbook.projectId = PROJECT_A_ID;
      disabledRunbook.isEnabled = false;
      disabledRunbook.steps = runbook.steps;
      jest
        .spyOn(RunbookService, "findOneById")
        .mockResolvedValueOnce(disabledRunbook);

      await expect(
        executeClosedLoopTool(
          "trigger_runbook",
          { runbookId: RUNBOOK_ID.toString() },
          McpCredentialUtil.none(),
          { ctx },
        ),
      ).rejects.toMatchObject({ statusCode: 400 });

      // Unreadable private incident rejected with 404 before creating execution
      jest.spyOn(IncidentService, "findOneBy").mockResolvedValueOnce(null);
      await expect(
        executeClosedLoopTool(
          "trigger_runbook",
          {
            runbookId: RUNBOOK_ID.toString(),
            incidentId: INCIDENT_ID.toString(),
          },
          McpCredentialUtil.none(),
          { ctx },
        ),
      ).rejects.toMatchObject({ statusCode: 404 });

      // NUL character in inputs rejected with 400
      await expect(
        executeClosedLoopTool(
          "trigger_runbook",
          {
            runbookId: RUNBOOK_ID.toString(),
            inputs: { bad: "abc\u0000def" },
          },
          McpCredentialUtil.none(),
          { ctx },
        ),
      ).rejects.toMatchObject({ statusCode: 400 });

      // Read-only caller without execute permission rejected with 403
      const viewerCtx: ClosedLoopToolContext = makeScopedContext({
        permissions: [makePermissionRow(Permission.ReadRunbook)],
      });
      await expect(
        executeClosedLoopTool(
          "trigger_runbook",
          { runbookId: RUNBOOK_ID.toString() },
          McpCredentialUtil.none(),
          { ctx: viewerCtx },
        ),
      ).rejects.toMatchObject({ statusCode: 403 });
    });

    it("trigger_workflow enforces WorkflowRunAccess, resolves record references, and enqueues workflow", async () => {
      const ctx: ClosedLoopToolContext = makeScopedContext();

      jest
        .spyOn(ServerProducts, "assertProductIsOn")
        .mockResolvedValue(undefined);
      const accessSpy: ReturnType<typeof jest.spyOn> = jest
        .spyOn(WorkflowRunAccess, "assertMayRunWorkflow")
        .mockResolvedValue(undefined);
      jest
        .spyOn(RunRecordValuesModule, "resolveRunRecordValues")
        .mockResolvedValue({ incidentNumber: "INC-8", resolved: true });
      const queueSpy: ReturnType<typeof jest.spyOn> = jest
        .spyOn(QueueWorkflow, "addWorkflowToQueue")
        .mockResolvedValue(undefined);

      const result: JSONObject = await executeClosedLoopTool(
        "trigger_workflow",
        {
          workflowId: WORKFLOW_ID.toString(),
          data: { incident: "INC-8" },
          isDryRun: true,
          failOnUnresolvedReferences: true,
        },
        McpCredentialUtil.none(),
        { ctx, dashboardBaseUrl: DASHBOARD_BASE },
      );

      expect(accessSpy).toHaveBeenCalledWith({
        databaseProps: ctx.props,
        projectId: PROJECT_A_ID,
        workflowId: WORKFLOW_ID,
      });
      expect(queueSpy).toHaveBeenCalledWith({
        workflowId: WORKFLOW_ID,
        returnValues: { incidentNumber: "INC-8", resolved: true },
        startedByUserId: USER_ID,
        isDryRun: true,
        failOnUnresolvedReferences: true,
      });
      expect(result["status"]).toBe("Scheduled");
      expect(result["isDryRun"]).toBe(true);

      // RunAs escalation or RBAC refusal surfaces 403
      accessSpy.mockRejectedValueOnce(
        new NotAuthorizedException("Not authorized to execute workflow."),
      );
      await expect(
        executeClosedLoopTool(
          "trigger_workflow",
          { workflowId: WORKFLOW_ID.toString() },
          McpCredentialUtil.none(),
          { ctx },
        ),
      ).rejects.toMatchObject({ statusCode: 403 });

      // Product switched off surfaces 403
      jest.spyOn(ServerProducts, "assertProductIsOn").mockRejectedValueOnce(
        new ProductSwitchedOffException({
          product: ProductKey.Workflows,
          reason: ServerProductOffReason.SwitchedOff,
        }),
      );
      await expect(
        executeClosedLoopTool(
          "trigger_workflow",
          { workflowId: WORKFLOW_ID.toString() },
          McpCredentialUtil.none(),
          { ctx },
        ),
      ).rejects.toMatchObject({ statusCode: 403 });
    });

    it("confirm_or_dismiss_insight enforces projectId, AIRunOutputReadFilter, RBAC, and updates verdict", async () => {
      const ctx: ClosedLoopToolContext = makeScopedContext();

      jest
        .spyOn(ServerProducts, "assertProductIsOn")
        .mockResolvedValue(undefined);

      const filterSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
        AIRunOutputReadFilter,
        "applyToRunKey",
      );

      const insight: AIInsight = new AIInsight();
      insight._id = INSIGHT_ID.toString();
      insight.id = INSIGHT_ID;
      insight.projectId = PROJECT_A_ID;
      insight.status = AIInsightStatus.ActionRequired;

      jest.spyOn(AIInsightService, "findOneBy").mockResolvedValue(insight);
      const verdictSpy: ReturnType<typeof jest.spyOn> = jest
        .spyOn(AIInsightService, "applyHumanVerdict")
        .mockResolvedValue({
          insightId: INSIGHT_ID,
          verdict: AIInsightHumanVerdict.Dismissed,
          status: AIInsightStatus.Dismissed,
        });

      const result: JSONObject = await executeClosedLoopTool(
        "confirm_or_dismiss_insight",
        {
          insightId: INSIGHT_ID.toString(),
          verdict: AIInsightHumanVerdict.Dismissed,
        },
        McpCredentialUtil.none(),
        { ctx, dashboardBaseUrl: DASHBOARD_BASE },
      );

      expect(filterSpy).toHaveBeenCalledWith(
        expect.objectContaining({
          modelType: AIInsight,
          column: "triageAiRunId",
        }),
      );
      expect(verdictSpy).toHaveBeenCalledWith({
        insightId: INSIGHT_ID,
        verdict: AIInsightHumanVerdict.Dismissed,
        byUserId: USER_ID,
      });
      expect(result["verdict"]).toBe(AIInsightHumanVerdict.Dismissed);
      expect(result["status"]).toBe(AIInsightStatus.Dismissed);

      // Cross-tenant / missing insight returns 404 without calling applyHumanVerdict
      verdictSpy.mockClear();
      jest.spyOn(AIInsightService, "findOneBy").mockResolvedValueOnce(null);
      await expect(
        executeClosedLoopTool(
          "confirm_or_dismiss_insight",
          {
            insightId: INSIGHT_ID.toString(),
            verdict: AIInsightHumanVerdict.Confirmed,
          },
          McpCredentialUtil.none(),
          { ctx },
        ),
      ).rejects.toMatchObject({ statusCode: 404 });
      expect(verdictSpy).not.toHaveBeenCalled();

      // Invalid verdict returns 400
      await expect(
        executeClosedLoopTool(
          "confirm_or_dismiss_insight",
          {
            insightId: INSIGHT_ID.toString(),
            verdict: "Maybe",
          },
          McpCredentialUtil.none(),
          { ctx },
        ),
      ).rejects.toMatchObject({ statusCode: 400 });
    });

    it("start_code_task enforces CodeTaskAccess, CodeTaskGate (Project.enableAi), context visibility, and branch validation", async () => {
      const ctx: ClosedLoopToolContext = makeScopedContext();

      jest
        .spyOn(ServerProducts, "assertProductIsOn")
        .mockResolvedValue(undefined);

      const repo: CodeRepository = new CodeRepository();
      repo._id = REPO_ID.toString();
      repo.id = REPO_ID;
      repo.name = "checkout-service";
      repo.mainBranchName = "main";

      jest
        .spyOn(CodeTaskAccess, "getReadableRepository")
        .mockResolvedValue(repo);
      jest.spyOn(CodeTaskAccess, "canAskInRepository").mockResolvedValue(true);
      const gateSpy: ReturnType<typeof jest.spyOn> = jest
        .spyOn(CodeTaskGate, "assertCanStart")
        .mockResolvedValue(undefined);

      jest.spyOn(CodeTaskContextBuilder, "build").mockResolvedValue([
        {
          type: CodeTaskContextType.Incident,
          label: "INC-9 Checkout outage",
          recordId: INCIDENT_ID.toString(),
        },
      ]);

      const insight: AIInsight = new AIInsight();
      insight._id = INSIGHT_ID.toString();
      insight.id = INSIGHT_ID;
      jest.spyOn(AIInsightService, "findOneBy").mockResolvedValue(insight);

      const createdRun: AIRun = new AIRun();
      createdRun._id = TASK_ID.toString();
      createdRun.id = TASK_ID;
      createdRun.status = AIRunStatus.Queued;
      createdRun.title = "Fix null dereference in checkout";

      const startSpy: ReturnType<typeof jest.spyOn> = jest
        .spyOn(CodeTaskRuns, "start")
        .mockResolvedValue(createdRun);

      const result: JSONObject = await executeClosedLoopTool(
        "start_code_task",
        {
          repositoryId: REPO_ID.toString(),
          message: "Investigate and fix null dereference in checkout handler",
          baseBranch: "release/v2",
          incidentId: INCIDENT_ID.toString(),
          aiInsightId: INSIGHT_ID.toString(),
        },
        McpCredentialUtil.none(),
        { ctx, dashboardBaseUrl: DASHBOARD_BASE },
      );

      expect(gateSpy).toHaveBeenCalledWith({
        props: ctx.props,
        projectId: PROJECT_A_ID,
        repository: repo,
        canAsk: true,
      });
      expect(startSpy).toHaveBeenCalledWith(
        expect.objectContaining({
          projectId: PROJECT_A_ID,
          userId: USER_ID,
          repository: repo,
          baseBranch: "release/v2",
          triggeredByAiInsightId: INSIGHT_ID,
          carries: {
            incidentIds: [INCIDENT_ID.toString()],
            alertIds: [],
          },
        }),
      );
      expect(result["taskId"]).toBe(TASK_ID.toString());
      expect(result["baseBranch"]).toBe("release/v2");

      // Gate failure when Project.enableAi is false refuses start
      startSpy.mockClear();
      gateSpy.mockRejectedValueOnce(
        new BadDataException("AI is turned off for this project."),
      );
      await expect(
        executeClosedLoopTool(
          "start_code_task",
          {
            repositoryId: REPO_ID.toString(),
            message: "Fix bug",
          },
          McpCredentialUtil.none(),
          { ctx },
        ),
      ).rejects.toMatchObject({ statusCode: 400 });
      expect(startSpy).not.toHaveBeenCalled();

      // Invalid branch name rejected with 400
      await expect(
        executeClosedLoopTool(
          "start_code_task",
          {
            repositoryId: REPO_ID.toString(),
            message: "Fix bug",
            baseBranch: "../escape",
          },
          McpCredentialUtil.none(),
          { ctx },
        ),
      ).rejects.toMatchObject({ statusCode: 400 });

      // Cross-tenant or unreadable repository rejected with 404
      jest
        .spyOn(CodeTaskAccess, "getReadableRepository")
        .mockRejectedValueOnce(new NotFoundException("Repository not found."));
      await expect(
        executeClosedLoopTool(
          "start_code_task",
          {
            repositoryId: REPO_ID.toString(),
            message: "Fix bug",
          },
          McpCredentialUtil.none(),
          { ctx },
        ),
      ).rejects.toMatchObject({ statusCode: 404 });
    });

    it("watch_pull_request_in_production gates ProductKey.Code, forwards tenant context, and respects MCP_READ_ONLY", async () => {
      const ctx: ClosedLoopToolContext = makeScopedContext();
      const prRowId: string = "99999999-9999-4999-8999-999999999999";

      const productSpy: ReturnType<typeof jest.spyOn> = jest
        .spyOn(ServerProducts, "assertProductIsOn")
        .mockResolvedValue(undefined);
      const watchSpy: ReturnType<typeof jest.spyOn> = jest
        .spyOn(ExternalPullRequestWatch, "watchPullRequest")
        .mockResolvedValue({
          pullRequestId: prRowId,
          codeRepositoryId: REPO_ID.toString(),
          pullRequestNumber: 482,
          pullRequestUrl: "https://github.com/acme/checkout/pull/482",
          pullRequestState: PullRequestState.Merged,
          status: "WaitingForDeploy",
          productionStatus: FixProductionStatus.AwaitingDeploy,
          productionCheck: FixProductionCheck.Telemetry,
          watchMode: ExternalPullRequestWatchMode.DeployGuardrail,
          postVerdictComment: true,
          alreadyRegistered: false,
          productionSummary:
            "Merged. Waiting for a recorded deploy of the service that contains the fix.",
        });

      const res: JSONObject = await executeClosedLoopTool(
        "watch_pull_request_in_production",
        {
          pullRequestUrl: "https://github.com/acme/checkout/pull/482",
          serviceId: SERVICE_ID.toString(),
          guardrailWatchHours: 4,
          source: "cursor",
        },
        McpCredentialUtil.none(),
        { ctx, dashboardBaseUrl: DASHBOARD_BASE },
      );

      expect(productSpy).toHaveBeenCalledWith(ProductKey.Code);
      expect(watchSpy).toHaveBeenCalledWith({
        projectId: PROJECT_A_ID,
        props: ctx.props,
        input: {
          pullRequestUrl: "https://github.com/acme/checkout/pull/482",
          serviceId: SERVICE_ID.toString(),
          guardrailWatchHours: 4,
          source: "cursor",
        },
      });
      expect(res["success"]).toBe(true);
      expect(res["tool"]).toBe("watch_pull_request_in_production");
      expect(res["pullRequestId"]).toBe(prRowId);
      expect(res["status"]).toBe("WaitingForDeploy");
      expect(res["watchMode"]).toBe(
        ExternalPullRequestWatchMode.DeployGuardrail,
      );

      // Refuses when ProductKey.Code is off
      watchSpy.mockClear();
      productSpy.mockRejectedValueOnce(
        new ProductSwitchedOffException({
          product: ProductKey.Code,
          reason: ServerProductOffReason.SwitchedOff,
        }),
      );
      await expect(
        executeClosedLoopTool(
          "watch_pull_request_in_production",
          {
            pullRequestUrl: "https://github.com/acme/checkout/pull/482",
            serviceId: SERVICE_ID.toString(),
          },
          McpCredentialUtil.none(),
          { ctx },
        ),
      ).rejects.toMatchObject({ statusCode: 403 });
      expect(watchSpy).not.toHaveBeenCalled();

      // Refuses when MCP_READ_ONLY=true
      process.env["MCP_READ_ONLY"] = "true";
      await expect(
        executeClosedLoopTool(
          "watch_pull_request_in_production",
          {
            pullRequestUrl: "https://github.com/acme/checkout/pull/482",
            serviceId: SERVICE_ID.toString(),
          },
          McpCredentialUtil.none(),
          { ctx },
        ),
      ).rejects.toMatchObject({ statusCode: 403 });
      delete process.env["MCP_READ_ONLY"];

      // Rejects unexpected projectId injection in args (additionalProperties: false)
      await expect(
        executeClosedLoopTool(
          "watch_pull_request_in_production",
          {
            pullRequestUrl: "https://github.com/acme/checkout/pull/482",
            serviceId: SERVICE_ID.toString(),
            projectId: PROJECT_B_ID.toString(),
          },
          McpCredentialUtil.none(),
          { ctx },
        ),
      ).rejects.toMatchObject({ statusCode: 400 });
    });

    it("get_pull_request_production_verdict remains available under MCP_READ_ONLY and returns structured verdict", async () => {
      const ctx: ClosedLoopToolContext = makeScopedContext({
        isReadOnlyCredential: true,
      });
      const prRowId: string = "99999999-9999-4999-8999-999999999999";

      const verdictSpy: ReturnType<typeof jest.spyOn> = jest
        .spyOn(ExternalPullRequestWatch, "getPullRequestVerdict")
        .mockResolvedValue({
          pullRequestId: prRowId,
          codeRepositoryId: REPO_ID.toString(),
          pullRequestNumber: 482,
          pullRequestUrl: "https://github.com/acme/checkout/pull/482",
          pullRequestState: PullRequestState.Merged,
          status: "Verified",
          productionStatus: FixProductionStatus.Verified,
          productionCheck: FixProductionCheck.Exception,
          watchMode: ExternalPullRequestWatchMode.TargetCheck,
          productionSummary:
            "No occurrence in the 24 hours since version v2.3.0 shipped the fix.",
          deployedAt: "2026-12-06T12:00:00.000Z",
          deployedVersion: "v2.3.0",
          productionCheckedAt: "2026-12-07T12:00:00.000Z",
          verdictCommentUrl:
            "https://github.com/acme/checkout/pull/482#issuecomment-12",
          isFinal: true,
        });

      process.env["MCP_READ_ONLY"] = "true";
      const res: JSONObject = await executeClosedLoopTool(
        "get_pull_request_production_verdict",
        {
          pullRequestUrl: "https://github.com/acme/checkout/pull/482",
        },
        McpCredentialUtil.none(),
        { ctx, dashboardBaseUrl: DASHBOARD_BASE },
      );

      expect(verdictSpy).toHaveBeenCalledWith({
        projectId: PROJECT_A_ID,
        props: expect.objectContaining({
          tenantId: PROJECT_A_ID,
          isReadOnlyCredential: true,
        }),
        input: {
          pullRequestUrl: "https://github.com/acme/checkout/pull/482",
        },
      });
      expect(res["success"]).toBe(true);
      expect(res["tool"]).toBe("get_pull_request_production_verdict");
      expect(res["status"]).toBe("Verified");
      expect(res["deployedVersion"]).toBe("v2.3.0");
      expect(res["isFinal"]).toBe(true);
      expect(res["verdictCommentUrl"]).toBe(
        "https://github.com/acme/checkout/pull/482#issuecomment-12",
      );

      // Maps NotFoundException cleanly to 404
      verdictSpy.mockRejectedValueOnce(
        new NotFoundException("Tracked pull request not found."),
      );
      await expect(
        executeClosedLoopTool(
          "get_pull_request_production_verdict",
          { pullRequestId: prRowId },
          McpCredentialUtil.none(),
          { ctx },
        ),
      ).rejects.toMatchObject({ statusCode: 404 });
    });
  });

  /*
   * -------------------------------------------------------------------------
   * 6. End-to-end MCP SDK Client + InMemoryTransport through ToolHandler
   * -------------------------------------------------------------------------
   */
  describe("end-to-end MCP ToolHandler dispatch", () => {
    it("dispatches both read and write closed-loop tools through MCP SDK Client", async () => {
      jest.spyOn(UserService, "isUserBlocked").mockResolvedValue(false);
      jest.spyOn(ProjectService, "isProjectBlocked").mockResolvedValue(false);
      jest
        .spyOn(AccessTokenService, "getUserGlobalAccessPermission")
        .mockResolvedValue(makeGlobalAccess([PROJECT_A_ID]));
      jest
        .spyOn(AccessTokenService, "getUserTenantAccessPermission")
        .mockResolvedValue(
          makeTenantAccess(PROJECT_A_ID, [
            makePermissionRow(Permission.ProjectMember),
          ]),
        );
      jest
        .spyOn(TeamMemberService, "getTeamIdsForUser")
        .mockResolvedValue([TEAM_ID]);
      jest
        .spyOn(CallerPlan, "withPlan")
        .mockImplementation(async (p: DatabaseCommonInteractionProps) => {
          return { ...p, currentPlan: PlanType.Enterprise };
        });

      jest
        .spyOn(ServerProducts, "assertProductIsOn")
        .mockResolvedValue(undefined);

      const insight: AIInsight = new AIInsight();
      insight._id = INSIGHT_ID.toString();
      insight.id = INSIGHT_ID;
      insight.projectId = PROJECT_A_ID;
      insight.title = "Latency regression on checkout";
      insight.status = AIInsightStatus.ActionRequired;

      jest.spyOn(AIInsightService, "findBy").mockResolvedValue([insight]);
      jest
        .spyOn(AIInsightService, "countBy")
        .mockResolvedValue(new PositiveNumber(1));
      jest.spyOn(AIInsightService, "findOneBy").mockResolvedValue(insight);
      jest.spyOn(AIInsightService, "applyHumanVerdict").mockResolvedValue({
        insightId: INSIGHT_ID,
        verdict: AIInsightHumanVerdict.Confirmed,
        status: AIInsightStatus.ActionRequired,
      });

      const allTools: Array<McpToolInfo> = generateAllTools();
      const [clientTransport, serverTransport]: [
        InMemoryTransport,
        InMemoryTransport,
      ] = InMemoryTransport.createLinkedPair();

      const mcpServer: McpServer = createMCPServerInstance();
      registerToolHandlers(
        mcpServer,
        allTools,
        makeOAuthCredential({
          scopes: [McpOAuthScope.Read, McpOAuthScope.Write],
        }),
      );
      await mcpServer.connect(serverTransport);

      const client: Client = new Client({
        name: "closed-loop-e2e-test",
        version: "1.0.0",
      });
      await client.connect(clientTransport);

      try {
        const listRes: {
          isError?: boolean;
          structuredContent?: Record<string, unknown>;
        } = (await client.callTool({
          name: "list_ai_insights",
          arguments: { limit: 5 },
        })) as {
          isError?: boolean;
          structuredContent?: Record<string, unknown>;
        };
        expect(listRes.isError).not.toBe(true);
        expect(listRes.structuredContent?.["tool"]).toBe("list_ai_insights");
        expect(listRes.structuredContent?.["returnedCount"]).toBe(1);

        const verdictRes: {
          isError?: boolean;
          structuredContent?: Record<string, unknown>;
        } = (await client.callTool({
          name: "confirm_or_dismiss_insight",
          arguments: {
            insightId: INSIGHT_ID.toString(),
            verdict: AIInsightHumanVerdict.Confirmed,
          },
        })) as {
          isError?: boolean;
          structuredContent?: Record<string, unknown>;
        };
        expect(verdictRes.isError).not.toBe(true);
        expect(verdictRes.structuredContent?.["tool"]).toBe(
          "confirm_or_dismiss_insight",
        );
        expect(verdictRes.structuredContent?.["verdict"]).toBe(
          AIInsightHumanVerdict.Confirmed,
        );
      } finally {
        await client.close();
        await mcpServer.close();
      }
    });
  });
});
