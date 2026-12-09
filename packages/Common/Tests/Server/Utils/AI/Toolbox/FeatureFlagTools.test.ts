import { afterEach, describe, expect, jest, test } from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import RumSession from "../../../../../Models/AnalyticsModels/RumSession";
import Span from "../../../../../Models/AnalyticsModels/Span";
import {
  isKnownAIActionSentence,
  isKnownAIActionTableWords,
} from "../../../../../Types/AI/AIActionWords";
import AIChatPermissionMode from "../../../../../Types/AI/AIChatPermissionMode";
import { AIChatCitationTargetType } from "../../../../../Types/AI/AIChatTypes";
import DatabaseCommonInteractionProps from "../../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import NotAuthorizedException from "../../../../../Types/Exception/NotAuthorizedException";
import ObjectID from "../../../../../Types/ObjectID";
import Permission from "../../../../../Types/Permission";
import ProductKey from "../../../../../Types/Product/ProductKey";
import {
  FeatureFlagCohortComparison,
  compareFeatureFlagVariants,
} from "../../../../../Utils/Telemetry/FeatureFlagAttributes";
import AIToolbox, {
  ToolCallOutcome,
} from "../../../../../Server/Utils/AI/Toolbox/Index";
import { QueryFeatureFlagImpactTool } from "../../../../../Server/Utils/AI/Toolbox/FeatureFlagTools";
import { getToolProducts } from "../../../../../Server/Utils/AI/Toolbox/ToolProducts";
import {
  ToolDomain,
  getDomainsForPrompt,
  selectRelevantToolsForTurn,
} from "../../../../../Server/Utils/AI/Toolbox/ToolSubsetter";
import {
  ObservabilityTool,
  ToolContext,
  ToolExecutionResult,
} from "../../../../../Server/Utils/AI/Toolbox/ToolTypes";
import FeatureFlagCohortAnalyzer, {
  FeatureFlagCohortAnalysisRequest,
  FeatureFlagCohortAnalysisResult,
} from "../../../../../Server/Utils/Telemetry/FeatureFlagCohortAnalyzer";
import TelemetryReadAccess from "../../../../../Server/Utils/Telemetry/TelemetryReadAccess";
import TelemetryReadScopeUtil from "../../../../../Server/Utils/Telemetry/TelemetryReadScope";
import ServiceService from "../../../../../Server/Services/ServiceService";

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const OTHER_PROJECT_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const SERVICE_ID: ObjectID = new ObjectID(
  "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
);

function buildMemberContext(options?: {
  allow?: Array<Permission> | undefined;
  block?: Array<Permission> | undefined;
  tenantId?: ObjectID | undefined;
}): ToolContext {
  const tenantId: ObjectID = options?.tenantId || PROJECT_ID;
  const allow: Array<Permission> = options?.allow || [
    Permission.ProjectMember,
    Permission.ReadTelemetryServiceTraces,
  ];
  const block: Array<Permission> = options?.block || [];

  const props: DatabaseCommonInteractionProps = {
    tenantId,
    userId: new ObjectID("33333333-3333-4333-8333-333333333333"),
    userGlobalAccessPermission: {
      globalPermissions: [Permission.Public],
      projectIds: [tenantId],
      _type: "UserGlobalAccessPermission",
    },
    userTenantAccessPermission: {
      [tenantId.toString()]: {
        projectId: tenantId,
        permissions: [
          ...allow.map((permission: Permission) => {
            return {
              permission,
              labelIds: [],
              isBlockPermission: false,
              _type: "UserPermission" as const,
            };
          }),
          ...block.map((permission: Permission) => {
            return {
              permission,
              labelIds: [],
              isBlockPermission: true,
              _type: "UserPermission" as const,
            };
          }),
        ],
        _type: "UserTenantAccessPermission",
      },
    },
  } as unknown as DatabaseCommonInteractionProps;

  return { projectId: PROJECT_ID, props };
}

function makeComparison(options: {
  flagKey: string;
  regressed: boolean;
}): FeatureFlagCohortComparison {
  return compareFeatureFlagVariants({
    flagKey: options.flagKey,
    serviceId: SERVICE_ID.toString(),
    serviceName: "checkout-api",
    providerName: "launchdarkly",
    variants: [
      {
        variant: "false",
        spanCount: 300,
        errorSpanCount: 1,
        p99LatencyMs: 120,
        exceptionCount: 0,
      },
      {
        variant: "true",
        spanCount: 300,
        errorSpanCount: options.regressed ? 45 : 2,
        p99LatencyMs: options.regressed ? 650 : 125,
        exceptionCount: options.regressed ? 25 : 0,
        sampleTraceId: "4bf92f3577b34da6a3ce929d0e0e4736",
      },
    ],
  });
}

describe("FeatureFlagTools — query_feature_flag_impact", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("is registered in AIToolbox as strictly read-only, mapped to Traces product, and routed by ToolSubsetter", () => {
    const tool: ObservabilityTool | undefined = AIToolbox.getToolByName(
      "query_feature_flag_impact",
    );
    expect(tool).toBeDefined();
    expect(tool?.isMutation).toBeFalsy();
    expect(tool?.setupAction).toBeUndefined();
    expect(tool?.prepareMutation).toBeUndefined();
    expect(tool?.asksInEveryMode).toBeUndefined();

    // Offered in ReadOnly mode as well as AskForApproval.
    const readOnlyNames: Array<string> = AIToolbox.getLlmToolDefinitions(
      AIChatPermissionMode.ReadOnly,
    ).map((d: { name: string }): string => {
      return d.name;
    });
    expect(readOnlyNames).toContain("query_feature_flag_impact");

    // Mapped in ToolProducts.
    expect(getToolProducts("query_feature_flag_impact")).toEqual([
      ProductKey.Traces,
    ]);

    // Routed by ToolSubsetter on feature-flag prompts.
    expect(
      getDomainsForPrompt("Did a feature flag rollout break checkout?"),
    ).toContain(ToolDomain.Traces);

    const subsetNames: Array<string> = selectRelevantToolsForTurn(
      AIToolbox.getLlmToolDefinitions(AIChatPermissionMode.ReadOnly),
      { prompt: "Check feature flag impact on checkout-api" },
    ).map((d: { name: string }): string => {
      return d.name;
    });
    expect(subsetNames).toContain("query_feature_flag_impact");
  });

  test("returns cohort impact rows, citation target, and table widget while scoping reads to caller permissions", async () => {
    const ctx: ToolContext = buildMemberContext();
    const capturedRequests: Array<FeatureFlagCohortAnalysisRequest> = [];

    jest
      .spyOn(TelemetryReadAccess, "getScope")
      .mockImplementation(async (modelType: unknown) => {
        if (modelType === Span) {
          return TelemetryReadScopeUtil.getUnrestrictedScope();
        }
        if (modelType === RumSession) {
          // Caller lacks RumSession read access -> tool must fail-closed on RUM!
          throw new NotAuthorizedException("No RUM session permission");
        }
        return TelemetryReadScopeUtil.getUnrestrictedScope();
      });

    jest
      .spyOn(FeatureFlagCohortAnalyzer, "analyze")
      .mockImplementation(
        async (
          request: FeatureFlagCohortAnalysisRequest,
        ): Promise<FeatureFlagCohortAnalysisResult> => {
          capturedRequests.push(request);
          return {
            comparisons: [
              makeComparison({ flagKey: "checkout-v2", regressed: true }),
              makeComparison({ flagKey: "dark-mode", regressed: false }),
            ],
            spansScanned: 1200,
            exceptionsScanned: 25,
            rumSessionsScanned: 0,
            truncatedFlags: false,
          };
        },
      );

    const result: ToolExecutionResult =
      await QueryFeatureFlagImpactTool.execute(
        {
          serviceId: SERVICE_ID.toString(),
          flagKey: "checkout-v2",
        },
        ctx,
      );

    expect(capturedRequests).toHaveLength(1);
    expect(capturedRequests[0]!.projectId.toString()).toBe(
      PROJECT_ID.toString(),
    );
    expect(capturedRequests[0]!.includeRum).toBe(false);
    expect(capturedRequests[0]!.flagKey).toBe("checkout-v2");
    expect(
      capturedRequests[0]!.serviceIds?.map((id: ObjectID) => {
        return id.toString();
      }),
    ).toEqual([SERVICE_ID.toString()]);

    expect(result.rowCount).toBe(2);
    expect(result.citationTarget).toEqual({
      type: AIChatCitationTargetType.Traces,
    });
    expect(result.citationLabel).toContain("2 flags");
    expect(result.citationLabel).toContain("1 regression");
    expect(result.dataForLlm).toContain("checkout-v2");
    expect(result.dataForLlm).toContain("error_rate");
    expect(result.widget).toBeDefined();

    /*
     * The chip and the table say their words, which the chat says in the
     * reader's language; their English is what the model and the exports
     * read (issues #7979, #7980).
     */
    expect(result.citationLabel).toBe(
      "Feature flag impact (2 flags, 1 regression)",
    );
    expect(isKnownAIActionSentence(result.citationWords!)).toBe(true);
    expect(result.widget!.title).toBe("Feature flag impact (2)");
    expect(isKnownAIActionTableWords(result.widget!.data.tableWords!)).toBe(
      true,
    );
  });

  test("filters to onlyRegressions when requested and marks isTruncated when limit caps output", async () => {
    const ctx: ToolContext = buildMemberContext();

    jest
      .spyOn(TelemetryReadAccess, "getScope")
      .mockResolvedValue(TelemetryReadScopeUtil.getUnrestrictedScope());

    jest.spyOn(FeatureFlagCohortAnalyzer, "analyze").mockResolvedValue({
      comparisons: [
        makeComparison({ flagKey: "bad-flag-1", regressed: true }),
        makeComparison({ flagKey: "bad-flag-2", regressed: true }),
        makeComparison({ flagKey: "healthy-flag", regressed: false }),
      ],
      spansScanned: 1800,
      exceptionsScanned: 50,
      rumSessionsScanned: 0,
      truncatedFlags: false,
    });

    const result: ToolExecutionResult =
      await QueryFeatureFlagImpactTool.execute(
        { onlyRegressions: true, limit: 1 },
        ctx,
      );

    expect(result.rowCount).toBe(1);
    expect(result.isTruncated).toBe(true);
    expect(result.dataForLlm).toContain("bad-flag-1");
    expect(result.dataForLlm).not.toContain("healthy-flag");
  });

  test("resolves service names strictly with ctx.props (never isRoot)", async () => {
    const ctx: ToolContext = buildMemberContext();
    const findBySpy: SpyInstance<typeof ServiceService.findBy> = jest
      .spyOn(ServiceService, "findBy")
      .mockResolvedValue([] as never);

    jest
      .spyOn(TelemetryReadAccess, "getScope")
      .mockResolvedValue(TelemetryReadScopeUtil.getUnrestrictedScope());

    jest
      .spyOn(FeatureFlagCohortAnalyzer, "analyze")
      .mockImplementation(
        async (
          request: FeatureFlagCohortAnalysisRequest,
        ): Promise<FeatureFlagCohortAnalysisResult> => {
          if (request.readers?.readServiceNames) {
            await request.readers.readServiceNames(request.projectId, [
              SERVICE_ID.toString(),
            ]);
          }
          return {
            comparisons: [],
            spansScanned: 0,
            exceptionsScanned: 0,
            rumSessionsScanned: 0,
            truncatedFlags: false,
          };
        },
      );

    await QueryFeatureFlagImpactTool.execute({}, ctx);

    expect(findBySpy).toHaveBeenCalledTimes(1);
    const callArg: {
      props?: DatabaseCommonInteractionProps;
    } = findBySpy.mock.calls[0]![0] as {
      props?: DatabaseCommonInteractionProps;
    };
    expect(callArg.props).toBe(ctx.props);
    expect(callArg.props?.isRoot).toBeFalsy();
  });

  test("AIToolbox.executeTool enforces RBAC and tenant scoping on query_feature_flag_impact", async () => {
    // Missing trace read permission -> refused before execution.
    const noPermCtx: ToolContext = buildMemberContext({
      allow: [Permission.ReadProjectIncident],
    });
    const refusedPerm: ToolCallOutcome = await AIToolbox.executeTool({
      name: "query_feature_flag_impact",
      args: {},
      ctx: noPermCtx,
    });
    expect(refusedPerm.success).toBe(false);

    // Cross-tenant props (tenantId !== projectId) -> refused before execution.
    const crossTenantCtx: ToolContext = buildMemberContext({
      tenantId: OTHER_PROJECT_ID,
    });
    const refusedTenant: ToolCallOutcome = await AIToolbox.executeTool({
      name: "query_feature_flag_impact",
      args: {},
      ctx: crossTenantCtx,
    });
    expect(refusedTenant.success).toBe(false);
  });
});
