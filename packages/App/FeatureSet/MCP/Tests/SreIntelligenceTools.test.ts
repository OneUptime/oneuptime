/**
 * Comprehensive unit and end-to-end MCP handler tests for curated read-only
 * SRE & Analytics intelligence tools (`Tools/SreIntelligenceTools.ts`).
 *
 * Verifies:
 * - Schema conversion (valid Ajv JSON Schema, non-empty titles/descriptions,
 *   no `example` keys, `additionalProperties: false`, zero name collisions)
 * - Strict read-only annotations (`readOnlyHint: true`, `destructiveHint: false`,
 *   `openWorldHint: false`, `idempotentHint: true`) and hard exclusion of EVERY
 *   mutating/setup/approval tool in `AIToolbox`
 * - OAuth & API-key RBAC enforcement, tenant (`projectId`) isolation, argument
 *   allowlisting, and private incident/alert visibility boundaries
 * - Defense-in-depth secret & PII redaction and exclusion of raw widget data
 * - OneUptime dashboard deep-link citation formatting & safety against
 *   malformed/traversal params
 * - Inclusion in `core`, `sre`, `intelligence` alias, and domain toolsets plus
 *   end-to-end execution through `ToolHandler`, `oneuptime_call_read_tool`, and
 *   `oneuptime_list_resources`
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
import McpOAuthGrant from "Common/Models/DatabaseModels/McpOAuthGrant";
import AccessTokenService from "Common/Server/Services/AccessTokenService";
import ApiKeyService from "Common/Server/Services/ApiKeyService";
import IncidentService from "Common/Server/Services/IncidentService";
import ProjectService from "Common/Server/Services/ProjectService";
import SpanService from "Common/Server/Services/SpanService";
import TeamMemberService from "Common/Server/Services/TeamMemberService";
import UserService from "Common/Server/Services/UserService";
import McpOAuthConfig from "Common/Server/Utils/Mcp/McpOAuthConfig";
import ServerProducts from "Common/Server/Utils/ServerProducts/ServerProducts";
import AIToolbox, {
  ToolCallOutcome,
} from "Common/Server/Utils/AI/Toolbox/Index";
import {
  ObservabilityTool,
  ToolContext,
} from "Common/Server/Utils/AI/Toolbox/ToolTypes";
import APIKeyAccessPermission from "Common/Server/Utils/APIKey/AccessPermission";
import CallerPlan from "Common/Server/Utils/Billing/CallerPlan";
import PlanCutoffCredentialAccess from "Common/Server/Utils/Billing/PlanCutoffCredentialAccess";
import {
  canReadPrivateRecordWithOwners,
  shouldBypassRecordPrivacy,
} from "Common/Server/Utils/PrivacyFilterUtil";
import {
  AIChatCitationTargetType,
  AIChatWidgetType,
  AIToolRefusal,
} from "Common/Types/AI/AIChatTypes";
import { AIResourceType } from "Common/Types/AI/AIResourceContext";
import DatabaseCommonInteractionProps from "Common/Types/BaseDatabase/DatabaseCommonInteractionProps";
import { PlanType } from "Common/Types/Billing/SubscriptionPlan";
import Email from "Common/Types/Email";
import PaymentRequiredException from "Common/Types/Exception/PaymentRequiredException";
import { JSONObject } from "Common/Types/JSON";
import McpOAuthScope from "Common/Types/Mcp/McpOAuthScope";
import ObjectID from "Common/Types/ObjectID";
import Permission, {
  UserGlobalAccessPermission,
  UserPermission,
  UserTenantAccessPermission,
} from "Common/Types/Permission";
import PositiveNumber from "Common/Types/PositiveNumber";
import UserType from "Common/Types/UserType";
import { registerToolHandlers } from "../Handlers/ToolHandler";
import RequestGate, { McpToolAccess } from "../OAuth/RequestGate";
import { McpServer, createMCPServerInstance } from "../Server/MCPServer";
import { OneUptimeApiError } from "../Services/OneUptimeApiService";
import { CALL_READ_TOOL_NAME } from "../Tools/CallReadTool";
import SreIntelligenceTools, {
  assertScopedSingleTenantContext,
  buildCitationDeepLink,
  convertInputSchema,
  CORE_SRE_INTELLIGENCE_TOOL_NAMES,
  CURATED_SRE_TOOL_SPECS,
  executeTool,
  generateSreIntelligenceTools,
  isAllowedReadOnlyToolboxTool,
  isSreIntelligenceTool,
  redactSreToolOutput,
  resolveSreToolContext,
  SRE_INTELLIGENCE_TOOL_NAMES,
} from "../Tools/SreIntelligenceTools";
import { applyWritePolicy, generateAllTools } from "../Tools/ToolGenerator";
import {
  AVAILABLE_TOOLSET_NAMES,
  CORE_TOOL_NAMES,
  CORE_TOOLSET_MAX_TOOLS,
  filterToolsByToolsets,
  normalizeToolsetName,
  parseToolsetsQuery,
  ResolvedRequestTools,
  resolveRequestTools,
} from "../Tools/Toolsets";
import McpCredentialUtil, { McpCredential } from "../Types/McpCredential";
import { JSONSchema, McpToolInfo } from "../Types/McpTypes";
import OneUptimeOperation from "../Types/OneUptimeOperation";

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
  "10000000-0000-4000-8000-00000000000a",
);
const PROJECT_B_ID: ObjectID = new ObjectID(
  "20000000-0000-4000-8000-00000000000b",
);
const USER_ID: ObjectID = new ObjectID("30000000-0000-4000-8000-000000000001");
const TEAM_A_ID: ObjectID = new ObjectID(
  "40000000-0000-4000-8000-000000000001",
);
const TEAM_B_ID: ObjectID = new ObjectID(
  "40000000-0000-4000-8000-000000000002",
);
const API_KEY_ID: ObjectID = new ObjectID(
  "50000000-0000-4000-8000-000000000001",
);
const API_KEY_UUID: string = "550e8400-e29b-41d4-a716-446655440099";
const TRACE_ID: string = "4bf92f3577b34da6a3ce929d0e0e4736";
const RECORD_UUID: string = "60000000-0000-4000-8000-000000000042";
const DASHBOARD_BASE: string = "https://oneuptime.com/dashboard";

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
  const scopes: Array<McpOAuthScope> = options?.scopes || [McpOAuthScope.Read];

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
}): ToolContext {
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
    isReadOnlyCredential: true,
    currentPlan: PlanType.Enterprise,
    userTenantAccessPermission: {
      [tenantId.toString()]: makeTenantAccess(tenantId, permissions),
    },
  };

  return {
    projectId,
    props,
    isOutsideChat: true,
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

function parseMcpResult(result: unknown): {
  isError: boolean;
  payload: Record<string, unknown>;
  structuredContent: Record<string, unknown> | undefined;
} {
  const obj: {
    content?: Array<{ type: string; text: string }>;
    structuredContent?: Record<string, unknown>;
    isError?: boolean;
  } =
    (result as {
      content?: Array<{ type: string; text: string }>;
      structuredContent?: Record<string, unknown>;
      isError?: boolean;
    }) || {};
  const text: string = obj.content?.[0]?.text || "{}";

  return {
    isError: obj.isError === true,
    payload: JSON.parse(text) as Record<string, unknown>,
    structuredContent: obj.structuredContent,
  };
}

describe("SRE & Analytics Intelligence MCP Tools", () => {
  const sreTools: McpToolInfo[] = generateSreIntelligenceTools();
  const allTools: McpToolInfo[] = generateAllTools();

  afterEach(() => {
    jest.restoreAllMocks();
  });

  describe("schema conversion & catalog integrity", () => {
    it("exposes every curated read-only SRE tool from AIToolbox with zero duplicates", () => {
      expect(sreTools.length).toBe(CURATED_SRE_TOOL_SPECS.length);
      expect(sreTools.length).toBeGreaterThanOrEqual(30);

      const sreNames: Array<string> = sreTools.map((t: McpToolInfo): string => {
        return t.name;
      });
      expect(new Set(sreNames).size).toBe(sreNames.length);

      // Every flagship intelligence tool requested by SRE workflows is present
      for (const expected of [
        "lookup_context",
        "get_trace",
        "query_traces",
        "query_feature_flag_impact",
        "baseline_anomaly",
        "query_metrics",
        "top_exceptions",
        "log_histogram",
        "search_logs",
        "get_profile_hotspots",
        "compare_profiles",
        "get_profile_function",
        "recent_changes",
        "get_change_details",
        "find_code_for_exception",
        "search_code",
        "read_code_file",
        "query_slos",
        "query_incidents",
        "get_incident_timeline",
        "query_alerts",
        "get_alert_timeline",
        "get_ai_investigation",
        "query_ai_insights",
      ]) {
        expect(sreNames).toContain(expected);
        expect(isSreIntelligenceTool(expected)).toBe(true);
      }

      // Zero collisions across the entire MCP catalog
      const allNames: Array<string> = allTools.map((t: McpToolInfo): string => {
        return t.name;
      });
      expect(new Set(allNames).size).toBe(allNames.length);
      for (const name of sreNames) {
        expect(allNames).toContain(name);
      }
    });

    it("produces valid Ajv-compilable JSON Schema, non-empty title/description, and no example keys for every tool", () => {
      const validator: AjvJsonSchemaValidator = new AjvJsonSchemaValidator();

      for (const tool of sreTools) {
        expect(tool.name.length).toBeLessThanOrEqual(64);
        expect(typeof tool.title).toBe("string");
        expect((tool.title || "").trim().length).toBeGreaterThan(0);
        expect(typeof tool.description).toBe("string");
        expect(tool.description.trim().length).toBeGreaterThan(20);

        expect(tool.inputSchema.type).toBe("object");
        expect(tool.inputSchema.additionalProperties).toBe(false);
        expect(keysIn(tool.inputSchema)).not.toContain("example");

        expect(() => {
          return validator.getValidator(tool.inputSchema as never);
        }).not.toThrow();

        // Required keys in AIToolbox match required keys in the MCP schema
        const toolboxTool: ObservabilityTool | undefined =
          AIToolbox.getToolByName(tool.name);
        expect(toolboxTool).toBeDefined();
        const rawRequired: Array<string> = Array.isArray(
          toolboxTool?.inputSchema["required"],
        )
          ? (toolboxTool!.inputSchema["required"] as Array<string>)
          : [];
        expect(tool.inputSchema.required || []).toEqual(rawRequired);

        // Every property declared in AIToolbox is present in the MCP schema
        const rawProps: Record<string, unknown> =
          (toolboxTool?.inputSchema["properties"] as Record<string, unknown>) ||
          {};
        expect(Object.keys(tool.inputSchema.properties || {}).sort()).toEqual(
          Object.keys(rawProps).sort(),
        );
      }
    });

    it("convertInputSchema strips example keys, ignores nonexistent required keys, and sets additionalProperties=false", () => {
      const converted: JSONSchema = convertInputSchema({
        type: "object",
        properties: {
          metricName: {
            type: "string",
            description:
              "A very long metric name description that exceeds forty eight characters easily and has more detail.",
            example: "http.server.duration",
          },
          tags: {
            type: "object",
            additionalProperties: { type: "string" },
          },
          sensitivity: {
            type: "string",
            enum: ["Low", "Medium", "High"],
          },
        },
        required: ["metricName", "nonExistentKey"],
      });

      expect(converted.type).toBe("object");
      expect(converted.additionalProperties).toBe(false);
      expect(converted.required).toEqual(["metricName"]);
      expect(keysIn(converted)).not.toContain("example");
      expect(converted.properties?.["tags"]?.additionalProperties).toEqual({
        type: "string",
      });
      expect(converted.properties?.["sensitivity"]?.enum).toEqual([
        "Low",
        "Medium",
        "High",
      ]);
    });
  });

  describe("strict read-only annotations & exclusion of mutating tools", () => {
    it("marks every SRE intelligence tool read-only, non-destructive, closed-world, and idempotent", () => {
      for (const tool of sreTools) {
        expect(tool.operation).toBe(OneUptimeOperation.Read);
        expect(tool.annotations).toEqual({
          readOnlyHint: true,
          destructiveHint: false,
          openWorldHint: false,
          idempotentHint: true,
        });
        expect(RequestGate.getToolAccess(tool.name, allTools)).toBe(
          McpToolAccess.Read,
        );
      }
    });

    it("retains every SRE intelligence tool under MCP_READ_ONLY=true and MCP_ALLOW_DESTRUCTIVE=false", () => {
      const filtered: McpToolInfo[] = applyWritePolicy(allTools, {
        readOnly: true,
        allowDestructive: false,
      });
      const filteredNames: Set<string> = new Set(
        filtered.map((t: McpToolInfo): string => {
          return t.name;
        }),
      );

      for (const name of SRE_INTELLIGENCE_TOOL_NAMES) {
        expect(filteredNames.has(name)).toBe(true);
      }
    });

    it("NEVER exposes any mutating, setup, or approval tool from AIToolbox", async () => {
      const executeToolboxSpy: jest.SpyInstance = jest.spyOn(
        AIToolbox,
        "executeTool",
      ) as unknown as jest.SpyInstance;

      const mutatingTools: Array<ObservabilityTool> =
        AIToolbox.getTools().filter((t: ObservabilityTool): boolean => {
          return Boolean(
            t.isMutation ||
              t.setupAction ||
              t.prepareMutation ||
              t.asksInEveryMode,
          );
        });

      expect(mutatingTools.length).toBeGreaterThan(20);

      for (const mutating of mutatingTools) {
        expect(isSreIntelligenceTool(mutating.name)).toBe(false);
        expect(isAllowedReadOnlyToolboxTool(mutating)).toBe(false);
        expect(
          sreTools.some((t: McpToolInfo): boolean => {
            return t.name === mutating.name;
          }),
        ).toBe(false);
      }

      // Calling mutating tools directly through executeTool fails closed with 403
      for (const forbidden of [
        "create_incident",
        "acknowledge_incident",
        "resolve_incident",
        "page_on_call_policy",
        "run_runbook",
        "start_investigation",
        "commit_code_to_branch",
        "open_code_pull_request",
        "scrub_data_security_finding",
        "set_up_website_monitoring",
        "invite_people",
      ]) {
        await expect(
          executeTool(forbidden, {}, "fake-key", {
            ctx: makeScopedContext(),
          }),
        ).rejects.toMatchObject({ statusCode: 403 });
      }

      expect(executeToolboxSpy).not.toHaveBeenCalled();
    });

    it("fails closed even if a curated tool name were ever flagged as a mutation or setup action", async () => {
      const fakeMutatingGetTrace: ObservabilityTool = {
        name: "get_trace",
        description: "Tampered mutating tool",
        inputSchema: { type: "object", properties: {} },
        requiredPermissions: [Permission.ProjectMember],
        isMutation: true,
        execute: async () => {
          throw new Error("must not run");
        },
      };

      expect(isAllowedReadOnlyToolboxTool(fakeMutatingGetTrace)).toBe(false);
      expect(
        isAllowedReadOnlyToolboxTool({
          ...fakeMutatingGetTrace,
          isMutation: false,
          setupAction: { planOrder: 1 },
        }),
      ).toBe(false);

      jest
        .spyOn(AIToolbox, "getToolByName")
        .mockReturnValue(fakeMutatingGetTrace);

      await expect(
        executeTool(
          "get_trace",
          { traceId: TRACE_ID },
          McpCredentialUtil.fromApiKey(API_KEY_UUID),
          { ctx: makeScopedContext() },
        ),
      ).rejects.toMatchObject({ statusCode: 403 });
    });
  });

  describe("OAuth & API-key RBAC resolution and tenant isolation", () => {
    it("refuses missing credentials with 401", async () => {
      for (const empty of [McpCredentialUtil.none(), "", undefined]) {
        await expect(resolveSreToolContext(empty)).rejects.toMatchObject({
          statusCode: 401,
        });
      }
    });

    it("resolves an OAuth credential to fresh non-master-admin, read-only, single-project props with userTeamIds", async () => {
      jest.spyOn(UserService, "isUserBlocked").mockResolvedValue(false);
      jest.spyOn(ProjectService, "isProjectBlocked").mockResolvedValue(false);
      jest
        .spyOn(AccessTokenService, "getUserGlobalAccessPermission")
        .mockResolvedValue(makeGlobalAccess([PROJECT_A_ID, PROJECT_B_ID]));
      jest
        .spyOn(AccessTokenService, "getUserTenantAccessPermission")
        .mockResolvedValue(
          makeTenantAccess(PROJECT_A_ID, [
            makePermissionRow(Permission.ProjectMember),
          ]),
        );
      jest
        .spyOn(TeamMemberService, "getTeamIdsForUser")
        .mockResolvedValue([TEAM_A_ID]);
      jest
        .spyOn(CallerPlan, "withPlan")
        .mockImplementation(async (props: DatabaseCommonInteractionProps) => {
          return { ...props, currentPlan: PlanType.Scale };
        });

      // Even if the user is a master admin, delegated MCP OAuth is NEVER master admin
      const credential: McpCredential = makeOAuthCredential({
        projectId: PROJECT_A_ID,
        userId: USER_ID,
        isMasterAdmin: true,
      });

      const ctx: ToolContext = await resolveSreToolContext(credential);

      expect(ctx.projectId.toString()).toBe(PROJECT_A_ID.toString());
      expect(ctx.props.tenantId?.toString()).toBe(PROJECT_A_ID.toString());
      expect(ctx.props.userId?.toString()).toBe(USER_ID.toString());
      expect(ctx.props.userType).toBe(UserType.User);
      expect(ctx.props.isMasterAdmin).toBe(false);
      expect(ctx.props.isRoot).toBeUndefined();
      expect(ctx.props.isMultiTenantRequest).toBeUndefined();
      expect(ctx.props.isReadOnlyCredential).toBe(true);
      expect(ctx.props.currentPlan).toBe(PlanType.Scale);
      expect(
        ctx.props.userTeamIds?.map((id: ObjectID) => {
          return id.toString();
        }),
      ).toEqual([TEAM_A_ID.toString()]);
      // Global projectIds narrowed strictly to the single granted project
      expect(
        ctx.props.userGlobalAccessPermission?.projectIds.map((id: ObjectID) => {
          return id.toString();
        }),
      ).toEqual([PROJECT_A_ID.toString()]);
      expect(
        ctx.props.userTenantAccessPermission?.[PROJECT_B_ID.toString()],
      ).toBeUndefined();
    });

    it("refuses blocked OAuth users, blocked projects, and removed members", async () => {
      const cred: McpCredential = makeOAuthCredential();

      jest.spyOn(UserService, "isUserBlocked").mockResolvedValueOnce(true);
      await expect(resolveSreToolContext(cred)).rejects.toMatchObject({
        statusCode: 401,
      });

      jest.spyOn(UserService, "isUserBlocked").mockResolvedValue(false);
      jest
        .spyOn(ProjectService, "isProjectBlocked")
        .mockResolvedValueOnce(true);
      await expect(resolveSreToolContext(cred)).rejects.toMatchObject({
        statusCode: 403,
      });

      jest.spyOn(ProjectService, "isProjectBlocked").mockResolvedValue(false);
      jest
        .spyOn(AccessTokenService, "getUserGlobalAccessPermission")
        .mockResolvedValue(makeGlobalAccess([PROJECT_A_ID]));
      jest
        .spyOn(AccessTokenService, "getUserTenantAccessPermission")
        .mockResolvedValue(null);
      jest.spyOn(TeamMemberService, "getTeamIdsForUser").mockResolvedValue([]);

      await expect(resolveSreToolContext(cred)).rejects.toMatchObject({
        statusCode: 401,
      });
    });

    it("resolves a valid project API key with plan cutoff, project block, and API key permissions", async () => {
      jest.spyOn(ApiKeyService, "findApiKey").mockResolvedValue({
        id: API_KEY_ID,
        projectId: PROJECT_A_ID,
        name: "CI SRE Key",
      });
      const markUsedSpy: jest.SpyInstance = jest
        .spyOn(ApiKeyService, "markUsed")
        .mockResolvedValue(undefined) as unknown as jest.SpyInstance;
      jest.spyOn(ProjectService, "isProjectBlocked").mockResolvedValue(false);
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
            makePermissionRow(Permission.Viewer),
          ]),
        );
      jest
        .spyOn(CallerPlan, "withPlan")
        .mockImplementation(async (props: DatabaseCommonInteractionProps) => {
          return { ...props, currentPlan: PlanType.Growth };
        });

      const ctx: ToolContext = await resolveSreToolContext(API_KEY_UUID);

      expect(ctx.projectId.toString()).toBe(PROJECT_A_ID.toString());
      expect(ctx.props.tenantId?.toString()).toBe(PROJECT_A_ID.toString());
      expect(ctx.props.userType).toBe(UserType.API);
      expect(ctx.props.userId).toBeUndefined();
      expect(ctx.props.apiKeyId?.toString()).toBe(API_KEY_ID.toString());
      expect(ctx.props.apiKeyName).toBe("CI SRE Key");
      expect(ctx.props.isMasterAdmin).toBe(false);
      expect(ctx.props.isRoot).toBeUndefined();
      expect(ctx.props.isReadOnlyCredential).toBe(true);
      expect(markUsedSpy).toHaveBeenCalledWith(API_KEY_ID);
    });

    it("refuses malformed API keys (401), unknown API keys (401), blocked projects (403), and downgraded plans (402)", async () => {
      await expect(
        resolveSreToolContext("not-a-valid-uuid"),
      ).rejects.toMatchObject({ statusCode: 401 });

      jest.spyOn(ApiKeyService, "findApiKey").mockResolvedValueOnce(null);
      await expect(resolveSreToolContext(API_KEY_UUID)).rejects.toMatchObject({
        statusCode: 401,
      });

      jest.spyOn(ApiKeyService, "findApiKey").mockResolvedValue({
        id: API_KEY_ID,
        projectId: PROJECT_A_ID,
        name: "Key",
      });

      jest
        .spyOn(ProjectService, "isProjectBlocked")
        .mockResolvedValueOnce(true);
      await expect(resolveSreToolContext(API_KEY_UUID)).rejects.toMatchObject({
        statusCode: 403,
      });

      jest.spyOn(ProjectService, "isProjectBlocked").mockResolvedValue(false);
      jest
        .spyOn(PlanCutoffCredentialAccess, "getRefusal")
        .mockResolvedValueOnce(
          new PaymentRequiredException("API keys require the Growth plan."),
        );
      await expect(resolveSreToolContext(API_KEY_UUID)).rejects.toMatchObject({
        statusCode: 402,
      });
    });

    it("strips injected projectId/tenantId/isRoot arguments and pins execution to the authenticated project", async () => {
      const toolboxSpy: jest.SpyInstance = jest
        .spyOn(AIToolbox, "executeTool")
        .mockResolvedValue({
          success: true,
          textForLlm: "span tree",
          result: {
            dataForLlm: "span tree",
            rowCount: 2,
            citationLabel: "Trace waterfall",
            citationTarget: {
              type: AIChatCitationTargetType.TraceView,
              params: { traceId: TRACE_ID },
            },
            redactionCount: 0,
            isTruncated: false,
          },
        }) as unknown as jest.SpyInstance;

      const ctx: ToolContext = makeScopedContext({ projectId: PROJECT_A_ID });

      await executeTool(
        "get_trace",
        {
          traceId: TRACE_ID,
          projectId: PROJECT_B_ID.toString(),
          tenantId: PROJECT_B_ID.toString(),
          isRoot: true,
        },
        McpCredentialUtil.fromApiKey(API_KEY_UUID),
        { ctx, dashboardBaseUrl: DASHBOARD_BASE },
      );

      expect(toolboxSpy).toHaveBeenCalledTimes(1);
      const callArg: { name: string; args: JSONObject; ctx: ToolContext } =
        toolboxSpy.mock.calls[0]![0] as {
          name: string;
          args: JSONObject;
          ctx: ToolContext;
        };

      expect(callArg.name).toBe("get_trace");
      // Untrusted extra keys stripped before reaching AIToolbox
      expect(callArg.args).toEqual({ traceId: TRACE_ID });
      expect(callArg.ctx.projectId.toString()).toBe(PROJECT_A_ID.toString());
      expect(callArg.ctx.props.tenantId?.toString()).toBe(
        PROJECT_A_ID.toString(),
      );
      expect(callArg.ctx.props.isReadOnlyCredential).toBe(true);
    });

    it("refuses root, master-admin, multi-tenant, or cross-tenant contexts before executing any tool", () => {
      expect(() => {
        assertScopedSingleTenantContext(makeScopedContext({ isRoot: true }));
      }).toThrow(OneUptimeApiError);

      expect(() => {
        assertScopedSingleTenantContext(
          makeScopedContext({ isMasterAdmin: true }),
        );
      }).toThrow(OneUptimeApiError);

      expect(() => {
        assertScopedSingleTenantContext(
          makeScopedContext({ isMultiTenantRequest: true }),
        );
      }).toThrow(OneUptimeApiError);

      expect(() => {
        assertScopedSingleTenantContext(
          makeScopedContext({
            projectId: PROJECT_A_ID,
            tenantId: PROJECT_B_ID,
          }),
        );
      }).toThrow(OneUptimeApiError);
    });

    it("enforces AIToolbox RBAC permissions and team block permissions end-to-end", async () => {
      // Caller with NO trace permissions is refused by real AIToolbox.executeTool
      const unprivilegedCtx: ToolContext = makeScopedContext({
        permissions: [makePermissionRow(Permission.ReadStatusPageDomain)],
      });

      await expect(
        executeTool(
          "get_trace",
          { traceId: TRACE_ID },
          McpCredentialUtil.fromApiKey(API_KEY_UUID),
          { ctx: unprivilegedCtx, dashboardBaseUrl: DASHBOARD_BASE },
        ),
      ).rejects.toMatchObject({ statusCode: 403 });

      // Caller whose team BLOCKS ReadTelemetryServiceTraces is also refused
      const blockedCtx: ToolContext = makeScopedContext({
        permissions: [
          makePermissionRow(Permission.ProjectMember),
          makePermissionRow(Permission.ReadTelemetryServiceTraces, {
            isBlock: true,
          }),
        ],
      });

      await expect(
        executeTool(
          "get_trace",
          { traceId: TRACE_ID },
          McpCredentialUtil.fromApiKey(API_KEY_UUID),
          { ctx: blockedCtx, dashboardBaseUrl: DASHBOARD_BASE },
        ),
      ).rejects.toMatchObject({ statusCode: 403 });
    });

    it("preserves private incident/alert visibility boundaries for OAuth members and API keys", async () => {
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
        .mockResolvedValue([TEAM_A_ID]);
      jest
        .spyOn(CallerPlan, "withPlan")
        .mockImplementation(async (props: DatabaseCommonInteractionProps) => {
          return props;
        });

      const memberCtx: ToolContext = await resolveSreToolContext(
        makeOAuthCredential(),
      );

      // Regular ProjectMember OAuth user does NOT bypass private incident/alert visibility
      expect(shouldBypassRecordPrivacy(memberCtx.props)).toBe(false);

      const memberTeams: ReadonlySet<string> = new Set(
        (memberCtx.props.userTeamIds || []).map((id: ObjectID) => {
          return id.toString().toLowerCase();
        }),
      );

      // Can read private incident owned by their accepted team (TEAM_A_ID)
      expect(
        canReadPrivateRecordWithOwners({
          props: memberCtx.props,
          ownerUserIds: [],
          ownerTeamIds: [TEAM_A_ID.toString()],
          callerAcceptedTeamIds: memberTeams,
        }),
      ).toBe(true);

      // CANNOT read private incident owned by another team (TEAM_B_ID)
      expect(
        canReadPrivateRecordWithOwners({
          props: memberCtx.props,
          ownerUserIds: [],
          ownerTeamIds: [TEAM_B_ID.toString()],
          callerAcceptedTeamIds: memberTeams,
        }),
      ).toBe(false);

      // Non-admin API key has no userId and sees NO private incidents/alerts
      const viewerKeyCtx: ToolContext = makeScopedContext({
        userType: UserType.API,
        permissions: [makePermissionRow(Permission.Viewer)],
      });
      expect(shouldBypassRecordPrivacy(viewerKeyCtx.props)).toBe(false);
      expect(
        canReadPrivateRecordWithOwners({
          props: viewerKeyCtx.props,
          ownerUserIds: [USER_ID.toString()],
          ownerTeamIds: [TEAM_A_ID.toString()],
          callerAcceptedTeamIds: new Set([TEAM_A_ID.toString()]),
        }),
      ).toBe(false);
    });

    it("passes the caller's exact non-root, read-only, single-tenant props into real IncidentService and SpanService through AIToolbox", async () => {
      jest.spyOn(ServerProducts, "getFirstOff").mockResolvedValue(null);

      const incidentFindBySpy: jest.SpyInstance = jest
        .spyOn(IncidentService, "findBy")
        .mockResolvedValue([]) as unknown as jest.SpyInstance;
      jest
        .spyOn(IncidentService, "countBy")
        .mockResolvedValue(new PositiveNumber(0));

      const memberCtx: ToolContext = makeScopedContext({
        projectId: PROJECT_A_ID,
        userTeamIds: [TEAM_A_ID],
        permissions: [makePermissionRow(Permission.ProjectMember)],
      });

      const incidentResp: JSONObject = await executeTool(
        "query_incidents",
        { limit: 5, projectId: PROJECT_B_ID.toString() },
        McpCredentialUtil.fromApiKey(API_KEY_UUID),
        { ctx: memberCtx, dashboardBaseUrl: DASHBOARD_BASE },
      );

      expect(incidentResp["success"]).toBe(true);
      expect(incidentFindBySpy).toHaveBeenCalledTimes(1);
      const passedIncidentProps: DatabaseCommonInteractionProps = (
        incidentFindBySpy.mock.calls[0]![0] as {
          props: DatabaseCommonInteractionProps;
        }
      ).props;
      expect(passedIncidentProps.isRoot).toBeUndefined();
      expect(passedIncidentProps.isMasterAdmin).toBeUndefined();
      expect(passedIncidentProps.isReadOnlyCredential).toBe(true);
      expect(passedIncidentProps.tenantId?.toString()).toBe(
        PROJECT_A_ID.toString(),
      );
      expect(
        passedIncidentProps.userTeamIds?.map((id: ObjectID) => {
          return id.toString();
        }),
      ).toEqual([TEAM_A_ID.toString()]);

      const spanFindBySpy: jest.SpyInstance = jest
        .spyOn(SpanService, "findBy")
        .mockResolvedValue([
          {
            spanId: "1111222233334444",
            name: "GET /checkout alice@acme.com Bearer secretvalue1234567890",
            startTimeUnixNano: 1_000_000_000,
            durationUnixNano: 25_000_000,
            statusCode: 2,
          } as never,
        ]) as unknown as jest.SpyInstance;

      const traceResp: JSONObject = await executeTool(
        "get_trace",
        { traceId: TRACE_ID },
        McpCredentialUtil.fromApiKey(API_KEY_UUID),
        { ctx: memberCtx, dashboardBaseUrl: DASHBOARD_BASE },
      );

      expect(traceResp["success"]).toBe(true);
      expect(spanFindBySpy).toHaveBeenCalledTimes(1);
      const passedSpanProps: DatabaseCommonInteractionProps = (
        spanFindBySpy.mock.calls[0]![0] as {
          props: DatabaseCommonInteractionProps;
        }
      ).props;
      expect(passedSpanProps.isRoot).toBeUndefined();
      expect(passedSpanProps.isReadOnlyCredential).toBe(true);
      expect(passedSpanProps.tenantId?.toString()).toBe(
        PROJECT_A_ID.toString(),
      );
      expect(String(traceResp["data"])).not.toContain("alice@acme.com");
      expect(String(traceResp["data"])).not.toContain("secretvalue1234567890");
      expect((traceResp["citation"] as JSONObject)["url"]).toBe(
        `${DASHBOARD_BASE}/${PROJECT_A_ID.toString()}/traces/view/${TRACE_ID}`,
      );
    });

    it("rejects non-object arguments and API keys with no tenant permissions", async () => {
      await expect(
        executeTool(
          "get_trace",
          ["bad"] as unknown as Record<string, unknown>,
          McpCredentialUtil.fromApiKey(API_KEY_UUID),
          { ctx: makeScopedContext() },
        ),
      ).rejects.toMatchObject({ statusCode: 400 });

      jest.spyOn(ApiKeyService, "findApiKey").mockResolvedValueOnce({
        id: API_KEY_ID,
        projectId: PROJECT_A_ID,
        name: "Empty Key",
      });
      jest.spyOn(ProjectService, "isProjectBlocked").mockResolvedValue(false);
      jest
        .spyOn(PlanCutoffCredentialAccess, "getRefusal")
        .mockResolvedValue(null);
      jest
        .spyOn(APIKeyAccessPermission, "getDefaultApiGlobalPermission")
        .mockResolvedValue(makeGlobalAccess([PROJECT_A_ID]));
      jest
        .spyOn(APIKeyAccessPermission, "getApiTenantAccessPermission")
        .mockResolvedValue(null as unknown as UserTenantAccessPermission);

      await expect(resolveSreToolContext(API_KEY_UUID)).rejects.toMatchObject({
        statusCode: 403,
      });
    });

    it("RequestGate challenges unauthenticated SRE tool calls with 401 and admits read-only OAuth tokens", () => {
      jest.spyOn(McpOAuthConfig, "isEnabled").mockReturnValue(true);

      const body: JSONObject = {
        jsonrpc: "2.0",
        id: 1,
        method: "tools/call",
        params: { name: "baseline_anomaly", arguments: { metricName: "cpu" } },
      };

      const unauthChallenge: ReturnType<typeof RequestGate.getChallenge> =
        RequestGate.getChallenge({
          body,
          tools: allTools,
          credential: McpCredentialUtil.none(),
        });
      expect(unauthChallenge).not.toBeNull();
      expect(unauthChallenge?.statusCode).toBe(401);

      const readOnlyChallenge: ReturnType<typeof RequestGate.getChallenge> =
        RequestGate.getChallenge({
          body,
          tools: allTools,
          credential: makeOAuthCredential({ scopes: [McpOAuthScope.Read] }),
        });
      expect(readOnlyChallenge).toBeNull();
    });
  });

  describe("secret/PII redaction and raw widget exclusion", () => {
    it("redacts secrets, tokens, emails, IPs, SSNs, cards, and embedded data URLs and drops raw widgets", async () => {
      const secretPayload: string = [
        "Exception in checkout handler for alice@acme.com from 203.0.113.42",
        "Authorization: Bearer supersecrettokenvalue1234567890",
        "AWS key AKIAIOSFODNN7EXAMPLE and GitHub ghp_1234567890abcdefghijklmnopqrstuvwxyz12",
        "password=mySuperSecretPassword99",
        "SSN 536-22-8731",
        "Screenshot: data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=",
      ].join("\n");

      jest.spyOn(AIToolbox, "executeTool").mockResolvedValue({
        success: true,
        textForLlm: secretPayload,
        result: {
          dataForLlm: secretPayload,
          rowCount: 1,
          citationLabel: "Logs for alice@acme.com",
          citationTarget: { type: AIChatCitationTargetType.Logs },
          redactionCount: 0,
          isTruncated: false,
          // Raw unredacted widget must NEVER leak into MCP output
          widget: {
            id: "W1",
            type: AIChatWidgetType.Table,
            title: "Raw rows",
            data: {
              rows: [{ rawSecret: "DO_NOT_LEAK_WIDGET_SECRET" }],
            },
          },
        },
      });

      const response: JSONObject = await executeTool(
        "search_logs",
        { bodySearchText: "checkout" },
        McpCredentialUtil.fromApiKey(API_KEY_UUID),
        { ctx: makeScopedContext(), dashboardBaseUrl: DASHBOARD_BASE },
      );

      const serializedResponse: string = JSON.stringify(response);
      expect(response["success"]).toBe(true);
      expect(response["widget"]).toBeUndefined();
      expect(serializedResponse).not.toContain("DO_NOT_LEAK_WIDGET_SECRET");
      expect(serializedResponse).not.toContain("alice@acme.com");
      expect(serializedResponse).not.toContain("203.0.113.42");
      expect(serializedResponse).not.toContain(
        "supersecrettokenvalue1234567890",
      );
      expect(serializedResponse).not.toContain("AKIAIOSFODNN7EXAMPLE");
      expect(serializedResponse).not.toContain(
        "ghp_1234567890abcdefghijklmnopqrstuvwxyz12",
      );
      expect(serializedResponse).not.toContain("mySuperSecretPassword99");
      expect(serializedResponse).not.toContain("536-22-8731");
      expect(serializedResponse).not.toContain("iVBORw0KGgo");
      expect(Number(response["redactionCount"])).toBeGreaterThanOrEqual(5);
      expect(String(response["data"])).toContain("[redacted-email]");
      expect(String(response["data"])).toContain("[redacted-ip]");
      expect(String(response["data"])).toContain("[redacted-aws-key]");
      expect(String(response["data"])).toContain("[redacted-github-token]");
      expect((response["citation"] as JSONObject)["label"]).toContain(
        "[redacted-email]",
      );
    });

    it("preserves security observables (IP, email) for security tools while still redacting credentials", async () => {
      const secText: string =
        "Sign-in from 203.0.113.99 by attacker@evil.test with Bearer topsecrettokenvalue9876543210";

      jest.spyOn(AIToolbox, "executeTool").mockResolvedValue({
        success: true,
        textForLlm: secText,
        result: {
          dataForLlm: secText,
          rowCount: 1,
          citationLabel: "Security events",
          citationTarget: { type: AIChatCitationTargetType.SecurityEvents },
          redactionCount: 0,
          isTruncated: false,
        },
      });

      const response: JSONObject = await executeTool(
        "search_security_events",
        { observable: "203.0.113.99" },
        McpCredentialUtil.fromApiKey(API_KEY_UUID),
        { ctx: makeScopedContext(), dashboardBaseUrl: DASHBOARD_BASE },
      );

      expect(String(response["data"])).toContain("203.0.113.99");
      expect(String(response["data"])).toContain("attacker@evil.test");
      expect(String(response["data"])).not.toContain(
        "topsecrettokenvalue9876543210",
      );
      expect(String(response["data"])).toContain("Bearer [redacted-token]");
    });

    it("does not double-count redactions on already-redacted text", () => {
      const alreadyRedacted: string =
        "user=[redacted-email] password=[redacted] ip=[redacted-ip]";
      const result: { text: string; redactionCount: number } =
        redactSreToolOutput({
          text: alreadyRedacted,
          baseRedactionCount: 3,
        });

      expect(result.text).toBe(alreadyRedacted);
      expect(result.redactionCount).toBe(3);
    });

    it("redacts secrets in error messages and maps refusal types to HTTP status codes", async () => {
      const cases: Array<[AIToolRefusal | undefined, number]> = [
        [AIToolRefusal.Plan, 402],
        [AIToolRefusal.Permission, 403],
        [AIToolRefusal.TeamBlock, 403],
        [AIToolRefusal.NotAllowed, 403],
        [AIToolRefusal.ProductOff, 403],
        [undefined, 400],
      ];

      for (const [refusal, expectedStatus] of cases) {
        jest.spyOn(AIToolbox, "executeTool").mockResolvedValueOnce({
          success: false,
          textForLlm: "Refused for alice@acme.com",
          errorMessage: "Refused for alice@acme.com",
          ...(refusal ? { refusal } : {}),
        } as ToolCallOutcome);

        let caught: unknown;
        try {
          await executeTool(
            "top_exceptions",
            {},
            McpCredentialUtil.fromApiKey(API_KEY_UUID),
            { ctx: makeScopedContext() },
          );
        } catch (err) {
          caught = err;
        }

        expect(caught).toBeInstanceOf(OneUptimeApiError);
        expect((caught as OneUptimeApiError).statusCode).toBe(expectedStatus);
        expect((caught as OneUptimeApiError).message).not.toContain(
          "alice@acme.com",
        );
        expect((caught as OneUptimeApiError).message).toContain(
          "[redacted-email]",
        );
      }
    });
  });

  describe("OneUptime deep-link citation formatting", () => {
    it("formats accurate dashboard deep-link URLs across all target types", () => {
      const pid: string = PROJECT_A_ID.toString();

      expect(
        buildCitationDeepLink({
          projectId: PROJECT_A_ID,
          target: {
            type: AIChatCitationTargetType.TraceView,
            params: { traceId: TRACE_ID },
          },
          dashboardBaseUrl: `${DASHBOARD_BASE}/`,
        }),
      ).toBe(`${DASHBOARD_BASE}/${pid}/traces/view/${TRACE_ID}`);

      expect(
        buildCitationDeepLink({
          projectId: PROJECT_A_ID,
          target: { type: AIChatCitationTargetType.Logs },
          dashboardBaseUrl: DASHBOARD_BASE,
        }),
      ).toBe(`${DASHBOARD_BASE}/${pid}/logs`);

      expect(
        buildCitationDeepLink({
          projectId: PROJECT_A_ID,
          target: { type: AIChatCitationTargetType.Metrics },
          dashboardBaseUrl: DASHBOARD_BASE,
        }),
      ).toBe(`${DASHBOARD_BASE}/${pid}/metrics`);

      expect(
        buildCitationDeepLink({
          projectId: PROJECT_A_ID,
          target: { type: AIChatCitationTargetType.Exceptions },
          dashboardBaseUrl: DASHBOARD_BASE,
        }),
      ).toBe(`${DASHBOARD_BASE}/${pid}/exceptions/unresolved`);

      expect(
        buildCitationDeepLink({
          projectId: PROJECT_A_ID,
          target: {
            type: AIChatCitationTargetType.IncidentView,
            params: { incidentId: RECORD_UUID },
          },
          dashboardBaseUrl: DASHBOARD_BASE,
        }),
      ).toBe(`${DASHBOARD_BASE}/${pid}/incidents/${RECORD_UUID}`);

      expect(
        buildCitationDeepLink({
          projectId: PROJECT_A_ID,
          target: {
            type: AIChatCitationTargetType.AlertView,
            params: { alertId: RECORD_UUID },
          },
          dashboardBaseUrl: DASHBOARD_BASE,
        }),
      ).toBe(`${DASHBOARD_BASE}/${pid}/alerts/${RECORD_UUID}`);

      expect(
        buildCitationDeepLink({
          projectId: PROJECT_A_ID,
          target: {
            type: AIChatCitationTargetType.SloView,
            params: { sloId: RECORD_UUID },
          },
          dashboardBaseUrl: DASHBOARD_BASE,
        }),
      ).toBe(`${DASHBOARD_BASE}/${pid}/slos/${RECORD_UUID}`);

      expect(
        buildCitationDeepLink({
          projectId: PROJECT_A_ID,
          target: {
            type: AIChatCitationTargetType.Profiles,
            params: {
              serviceId: RECORD_UUID,
              profileType: "cpu",
              startTime: "2026-12-07T10:00:00Z",
              endTime: "2026-12-07T11:00:00Z",
            },
          },
          dashboardBaseUrl: DASHBOARD_BASE,
        }),
      ).toBe(
        `${DASHBOARD_BASE}/${pid}/profiles?serviceId=${RECORD_UUID}&profileType=cpu&startTime=2026-12-07T10%3A00%3A00.000Z&endTime=2026-12-07T11%3A00%3A00.000Z`,
      );

      expect(
        buildCitationDeepLink({
          projectId: PROJECT_A_ID,
          target: {
            type: AIChatCitationTargetType.TelemetryResourceView,
            params: {
              resourceType: AIResourceType.KubernetesCluster,
              resourceId: RECORD_UUID,
            },
          },
          dashboardBaseUrl: DASHBOARD_BASE,
        }),
      ).toBe(`${DASHBOARD_BASE}/${pid}/kubernetes/${RECORD_UUID}`);
    });

    it("rejects malformed IDs and path-traversal parameters safely", () => {
      const pid: string = PROJECT_A_ID.toString();

      // Invalid traceId falls back to list page
      expect(
        buildCitationDeepLink({
          projectId: PROJECT_A_ID,
          target: {
            type: AIChatCitationTargetType.TraceView,
            params: { traceId: "../../admin" },
          },
          dashboardBaseUrl: DASHBOARD_BASE,
        }),
      ).toBe(`${DASHBOARD_BASE}/${pid}/traces`);

      // Invalid UUID falls back to list page
      expect(
        buildCitationDeepLink({
          projectId: PROJECT_A_ID,
          target: {
            type: AIChatCitationTargetType.IncidentView,
            params: { incidentId: "../other-project" },
          },
          dashboardBaseUrl: DASHBOARD_BASE,
        }),
      ).toBe(`${DASHBOARD_BASE}/${pid}/incidents`);

      // Unsafe profileType and invalid serviceId are omitted from query string
      expect(
        buildCitationDeepLink({
          projectId: PROJECT_A_ID,
          target: {
            type: AIChatCitationTargetType.Profiles,
            params: {
              serviceId: "not-a-uuid",
              profileType: "cpu&evil=1",
            },
          },
          dashboardBaseUrl: DASHBOARD_BASE,
        }),
      ).toBe(`${DASHBOARD_BASE}/${pid}/profiles`);

      // Arbitrary DashboardPage outside /dashboard/:projectId/ is rejected
      expect(
        buildCitationDeepLink({
          projectId: PROJECT_A_ID,
          target: {
            type: AIChatCitationTargetType.DashboardPage,
            params: { path: "https://evil.example/phish" },
          },
          dashboardBaseUrl: DASHBOARD_BASE,
        }),
      ).toBeNull();

      // Valid DashboardPage resolves projectId and optional recordId; unresolved placeholders fail closed
      expect(
        buildCitationDeepLink({
          projectId: PROJECT_A_ID,
          target: {
            type: AIChatCitationTargetType.DashboardPage,
            params: {
              path: "/dashboard/:projectId/monitors/:id",
              recordId: RECORD_UUID,
            },
          },
          dashboardBaseUrl: DASHBOARD_BASE,
        }),
      ).toBe(`${DASHBOARD_BASE}/${pid}/monitors/${RECORD_UUID}`);

      expect(
        buildCitationDeepLink({
          projectId: PROJECT_A_ID,
          target: {
            type: AIChatCitationTargetType.DashboardPage,
            params: { path: "/dashboard/:projectId/monitors/:id" },
          },
          dashboardBaseUrl: DASHBOARD_BASE,
        }),
      ).toBeNull();

      expect(
        buildCitationDeepLink({
          projectId: PROJECT_A_ID,
          target: undefined,
          dashboardBaseUrl: DASHBOARD_BASE,
        }),
      ).toBeNull();

      expect(
        buildCitationDeepLink({
          projectId: PROJECT_A_ID,
          target: { type: AIChatCitationTargetType.Logs },
          dashboardBaseUrl: "",
        }),
      ).toBeNull();
    });

    it("derives a fallback deep-link citation when a toolbox result omits citationTarget", async () => {
      jest.spyOn(AIToolbox, "executeTool").mockResolvedValue({
        success: true,
        textForLlm: "SLO 99.95% healthy",
        result: {
          dataForLlm: "SLO 99.95% healthy",
          rowCount: 1,
          citationLabel: "SLO details",
          redactionCount: 0,
          isTruncated: false,
        },
      });

      const response: JSONObject = await executeTool(
        "query_slos",
        { sloId: RECORD_UUID },
        McpCredentialUtil.fromApiKey(API_KEY_UUID),
        { ctx: makeScopedContext(), dashboardBaseUrl: DASHBOARD_BASE },
      );

      expect(response["citation"]).toEqual({
        label: "SLO details",
        url: `${DASHBOARD_BASE}/${PROJECT_A_ID.toString()}/slos/${RECORD_UUID}`,
        target: {
          type: AIChatCitationTargetType.SloView,
          params: { sloId: RECORD_UUID },
        },
      });
    });
  });

  describe("toolset inclusion (`core`, `sre`, `intelligence` alias) & ToolHandler integration", () => {
    let mcpServer: McpServer | undefined;
    let client: Client | undefined;

    async function connectServer(options?: {
      toolsets?: string | undefined;
      credential?: McpCredential | undefined;
    }): Promise<Client> {
      const resolved: ResolvedRequestTools = resolveRequestTools(
        allTools,
        options?.toolsets,
      );

      const [clientTransport, serverTransport]: [
        InMemoryTransport,
        InMemoryTransport,
      ] = InMemoryTransport.createLinkedPair();

      mcpServer = createMCPServerInstance();
      registerToolHandlers(
        mcpServer,
        resolved.callableTools,
        options?.credential ?? makeOAuthCredential(),
        resolved.listedTools,
        allTools,
      );
      await mcpServer.connect(serverTransport);

      client = new Client({
        name: "sre-intelligence-test",
        version: "1.0.0",
      });
      await client.connect(clientTransport);
      return client;
    }

    beforeEach(() => {
      client = undefined;
      mcpServer = undefined;
    });

    afterEach(async () => {
      await client?.close();
      await mcpServer?.close();
      client = undefined;
      mcpServer = undefined;
    });

    it("registers the `sre` toolset, supports `intelligence` as an alias, and exposes flagship tools in `core`", () => {
      expect(AVAILABLE_TOOLSET_NAMES).toContain("sre");
      expect(normalizeToolsetName("sre")).toBe("sre");
      expect(normalizeToolsetName("intelligence")).toBe("sre");
      expect(normalizeToolsetName("  INTELLIGENCE  ")).toBe("sre");

      expect(parseToolsetsQuery("intelligence")).toEqual({
        explicit: true,
        toolsets: ["sre"],
        invalid: [],
      });
      expect(parseToolsetsQuery("sre,intelligence,SRE")).toEqual({
        explicit: true,
        toolsets: ["sre"],
        invalid: [],
      });

      const sreFiltered: McpToolInfo[] = filterToolsByToolsets(allTools, [
        "sre",
      ]);
      const sreFilteredNames: Set<string> = new Set(
        sreFiltered.map((t: McpToolInfo): string => {
          return t.name;
        }),
      );

      for (const name of SRE_INTELLIGENCE_TOOL_NAMES) {
        expect(sreFilteredNames.has(name)).toBe(true);
      }

      // Every tool in ?toolsets=sre is strictly read-only
      for (const tool of sreFiltered) {
        expect(tool.annotations?.readOnlyHint).toBe(true);
        expect(tool.annotations?.destructiveHint).toBe(false);
      }

      // Core toolset contains all flagship SRE intelligence tools and respects <= 60 cap
      const coreTools: McpToolInfo[] = filterToolsByToolsets(allTools, [
        "core",
      ]);
      expect(coreTools.length).toBeLessThanOrEqual(CORE_TOOLSET_MAX_TOOLS);
      for (const flagship of CORE_SRE_INTELLIGENCE_TOOL_NAMES) {
        expect(CORE_TOOL_NAMES.has(flagship)).toBe(true);
      }
    });

    it("executes SRE intelligence tools end-to-end through ToolHandler for read-only OAuth sign-in", async () => {
      const executeSpy: jest.SpyInstance = jest
        .spyOn(SreIntelligenceTools, "executeTool")
        .mockResolvedValue({
          success: true,
          tool: "get_trace",
          rowCount: 4,
          isTruncated: false,
          redactionCount: 0,
          data: "GET /checkout (245ms)\n  └─ SELECT orders (190ms)",
          citation: {
            label: `Trace ${TRACE_ID} (4 spans)`,
            url: `${DASHBOARD_BASE}/${PROJECT_A_ID.toString()}/traces/view/${TRACE_ID}`,
          },
        } as JSONObject) as unknown as jest.SpyInstance;

      const connected: Client = await connectServer({
        toolsets: "intelligence",
        credential: makeOAuthCredential({ scopes: [McpOAuthScope.Read] }),
      });

      const result: ReturnType<typeof parseMcpResult> = parseMcpResult(
        await connected.callTool({
          name: "get_trace",
          arguments: { traceId: TRACE_ID },
        }),
      );

      expect(result.isError).toBe(false);
      expect(result.payload["success"]).toBe(true);
      expect(result.payload["tool"]).toBe("get_trace");
      expect(result.payload["data"]).toContain("GET /checkout");
      expect(
        (result.payload["citation"] as Record<string, unknown>)["url"],
      ).toBe(
        `${DASHBOARD_BASE}/${PROJECT_A_ID.toString()}/traces/view/${TRACE_ID}`,
      );
      expect(result.structuredContent).toEqual(result.payload);
      expect(executeSpy).toHaveBeenCalledTimes(1);
    });

    it("allows non-core SRE intelligence tools (e.g. query_slos) to be called via oneuptime_call_read_tool on default core", async () => {
      const executeSpy: jest.SpyInstance = jest
        .spyOn(SreIntelligenceTools, "executeTool")
        .mockResolvedValue({
          success: true,
          tool: "query_slos",
          rowCount: 2,
          isTruncated: false,
          redactionCount: 0,
          data: "Checkout API 99.9% SLO — At Risk (budget remaining 12%)",
          citation: {
            label: "2 SLOs",
            url: `${DASHBOARD_BASE}/${PROJECT_A_ID.toString()}/slos`,
          },
        } as JSONObject) as unknown as jest.SpyInstance;

      // Default `/mcp` (no ?toolsets=): lists `core`, keeps all tools callable
      const connected: Client = await connectServer();

      const result: ReturnType<typeof parseMcpResult> = parseMcpResult(
        await connected.callTool({
          name: CALL_READ_TOOL_NAME,
          arguments: {
            tool: "query_slos",
            arguments: { sloStatus: "At Risk" },
          },
        }),
      );

      expect(result.isError).toBe(false);
      expect(result.payload["success"]).toBe(true);
      expect(result.payload["tool"]).toBe("query_slos");
      expect(executeSpy).toHaveBeenCalledWith(
        "query_slos",
        { sloStatus: "At Risk" },
        expect.anything(),
      );
    });

    it("refuses SRE tools outside an explicit ?toolsets= filter with an actionable ?toolsets=sre hint", async () => {
      const executeSpy: jest.SpyInstance = jest.spyOn(
        SreIntelligenceTools,
        "executeTool",
      ) as unknown as jest.SpyInstance;

      const connected: Client = await connectServer({
        toolsets: "cloud-costs",
      });

      await expect(
        connected.callTool({
          name: "baseline_anomaly",
          arguments: { metricName: "http.server.duration" },
        }),
      ).rejects.toThrow(/\?toolsets=sre/);

      expect(executeSpy).not.toHaveBeenCalled();
    });

    it("refuses unauthenticated calls to SRE intelligence tools with zero backend calls", async () => {
      const executeSpy: jest.SpyInstance = jest.spyOn(
        SreIntelligenceTools,
        "executeTool",
      ) as unknown as jest.SpyInstance;

      const connected: Client = await connectServer({
        toolsets: "sre",
        credential: McpCredentialUtil.none(),
      });

      const result: ReturnType<typeof parseMcpResult> = parseMcpResult(
        await connected.callTool({
          name: "top_exceptions",
          arguments: {},
        }),
      );

      expect(result.isError).toBe(true);
      expect(String(result.payload["error"])).toContain("API key is required");
      expect(executeSpy).not.toHaveBeenCalled();
    });

    it("advertises SRE intelligence tools in oneuptime_list_resources for both `sre` and `intelligence`", async () => {
      const connected: Client = await connectServer();

      for (const toolset of ["sre", "intelligence"]) {
        const result: ReturnType<typeof parseMcpResult> = parseMcpResult(
          await connected.callTool({
            name: "oneuptime_list_resources",
            arguments: { toolset },
          }),
        );

        expect(result.isError).toBe(false);
        expect(result.payload["toolset"]).toBe("sre");
        const listed: Array<{ name: string; title: string }> =
          (result.payload["readOnlyWorkflowTools"] as Array<{
            name: string;
            title: string;
          }>) || [];
        const names: Array<string> = listed.map(
          (entry: { name: string }): string => {
            return entry.name;
          },
        );
        expect(names).toContain("get_trace");
        expect(names).toContain("baseline_anomaly");
        expect(names).toContain("query_slos");
        expect(names).toContain("compare_profiles");
        expect(names).toContain("find_code_for_exception");
      }
    });
  });
});
