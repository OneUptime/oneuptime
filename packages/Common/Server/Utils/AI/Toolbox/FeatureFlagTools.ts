import RumSession from "../../../../Models/AnalyticsModels/RumSession";
import Span from "../../../../Models/AnalyticsModels/Span";
import Service from "../../../../Models/DatabaseModels/Service";
import { aiActionSentence } from "../../../../Types/AI/AIActionWords";
import {
  AIChatCitationTargetType,
  AIChatWidgetColumn,
} from "../../../../Types/AI/AIChatTypes";
import {
  AI_READ_TELEMETRY_TABLE_TITLES,
  AI_TOOL_CITATION_PLURALS,
  AI_TOOL_CITATIONS,
} from "../../../../Types/AI/AIReadTableWords";
import Dictionary from "../../../../Types/Dictionary";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import Permission from "../../../../Types/Permission";
import { translationKey } from "../../../../Types/Translator";
import {
  FeatureFlagCohortComparison,
  FeatureFlagComparisonVerdict,
  FeatureFlagVariantMetrics,
  FeatureFlagVariantRegression,
} from "../../../../Utils/Telemetry/FeatureFlagAttributes";
import ServiceService from "../../../Services/ServiceService";
import QueryHelper from "../../../Types/Database/QueryHelper";
import logger from "../../Logger";
import FeatureFlagCohortAnalyzer, {
  FeatureFlagCohortAnalysisResult,
} from "../../Telemetry/FeatureFlagCohortAnalyzer";
import TelemetryReadAccess from "../../Telemetry/TelemetryReadAccess";
import {
  TelemetryReadScope,
  TelemetryServiceFilter,
} from "../../Telemetry/TelemetryReadScope";
import {
  citationSentence,
  countedValue,
  countFigure,
  windowSentence,
} from "./ReadTableWords";
import ToolResultSerializer, { SerializedResult } from "./Serializer";
import {
  ObservabilityTool,
  TimeRangeSchemaProperties,
  ToolArgs,
  ToolContext,
  ToolExecutionResult,
} from "./ToolTypes";
import WidgetBuilder from "./WidgetBuilder";

/*
 * Read-only AI SRE & MCP tool (`query_feature_flag_impact`) exposing
 * deterministic OpenTelemetry `feature_flag.*` variant cohort analysis (#13214).
 *
 * Security invariants:
 * - Strictly read-only: no mutation, prepare, or approval hooks.
 * - Strictly caller-scoped: every span/exception read is narrowed through
 *   `TelemetryReadAccess.getScope(Span, ctx.props)` and `ToolArgs.spanScope`
 *   + `ToolArgs.scopeServiceIds`. RUM session enrichment is only enabled when
 *   the caller also has `RumSession` read scope (fail-closed).
 * - Service names are read with `ctx.props` (never `isRoot`).
 */

const FEATURE_FLAG_READ_PERMISSIONS: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.ProjectMember,
  Permission.Viewer,
  Permission.TelemetryAdmin,
  Permission.TelemetryMember,
  Permission.TelemetryViewer,
  Permission.ReadTelemetryServiceTraces,
];

const DEFAULT_FLAG_LIMIT: number = 20;
const MAX_FLAG_LIMIT: number = 50;

function roundPercent(numerator: number, denominator: number): number {
  if (denominator <= 0) {
    return 0;
  }
  return Math.round((numerator / denominator) * 10_000) / 100;
}

function formatVariantRow(variant: FeatureFlagVariantMetrics): JSONObject {
  return {
    variant: variant.variant,
    spans: variant.spanCount,
    errors: variant.errorSpanCount,
    errorRatePercent: roundPercent(variant.errorSpanCount, variant.spanCount),
    p99Ms: Math.round(variant.p99LatencyMs * 100) / 100,
    exceptions: variant.exceptionCount,
    exceptionRatePercent: roundPercent(
      variant.exceptionCount,
      variant.spanCount,
    ),
    ...(variant.rumSessionCount !== undefined
      ? {
          rumSessions: variant.rumSessionCount,
          rumErrorSessions: variant.rumErrorSessionCount || 0,
        }
      : {}),
  };
}

function formatComparisonRow(
  comparison: FeatureFlagCohortComparison,
): JSONObject {
  const topRegression: FeatureFlagVariantRegression | undefined =
    comparison.regressions[0];

  return {
    flagKey: comparison.flagKey,
    service: comparison.serviceName || comparison.serviceId || "project",
    ...(comparison.serviceId ? { serviceId: comparison.serviceId } : {}),
    ...(comparison.providerName ? { provider: comparison.providerName } : {}),
    verdict: comparison.verdict,
    ...(comparison.baselineVariant
      ? { baselineVariant: comparison.baselineVariant }
      : {}),
    ...(topRegression
      ? {
          suspectVariant: topRegression.suspectVariant,
          signals: topRegression.signals,
          reasons: topRegression.reasons,
          errorRateBaselinePercent: roundPercent(
            topRegression.baselineMetrics.errorSpanCount,
            topRegression.baselineMetrics.spanCount,
          ),
          errorRateSuspectPercent: roundPercent(
            topRegression.suspectMetrics.errorSpanCount,
            topRegression.suspectMetrics.spanCount,
          ),
          p99BaselineMs: topRegression.p99BaselineMs,
          p99SuspectMs: topRegression.p99SuspectMs,
          ...(topRegression.suspectMetrics.sampleTraceId
            ? { sampleTraceId: topRegression.suspectMetrics.sampleTraceId }
            : {}),
        }
      : {}),
    variantCount: comparison.variants.length,
    variants: comparison.variants.map(formatVariantRow),
    explanation: comparison.explanation,
  };
}

async function readCallerServiceNames(
  ctx: ToolContext,
  serviceIds: Array<string>,
): Promise<Dictionary<string>> {
  const validIds: Array<ObjectID> = Array.from(new Set(serviceIds))
    .filter((id: string): boolean => {
      return ObjectID.isValidUUID(id);
    })
    .map((id: string): ObjectID => {
      return new ObjectID(id);
    });

  if (validIds.length === 0) {
    return {};
  }

  const names: Dictionary<string> = {};
  try {
    const services: Array<Service> = await ServiceService.findBy({
      query: {
        projectId: ctx.projectId,
        _id: QueryHelper.any(validIds),
      } as never,
      select: { _id: true, name: true },
      limit: validIds.length,
      skip: 0,
      props: ctx.props,
    });

    for (const service of services) {
      if (service._id && service.name) {
        names[service._id.toString()] = service.name;
      }
    }
  } catch (error) {
    logger.debug(
      `query_feature_flag_impact: could not resolve service names: ${error}`,
    );
  }

  return names;
}

export const QueryFeatureFlagImpactTool: ObservabilityTool = {
  name: "query_feature_flag_impact",
  description:
    "Analyze OpenTelemetry feature_flag.* telemetry across spans, span events, exceptions, and RUM sessions to compare error rate, p99 latency, and exception rate by flag variant and pinpoint feature-flag-induced regressions.",
  inputSchema: {
    type: "object",
    properties: {
      ...TimeRangeSchemaProperties,
      serviceId: {
        type: "string",
        description: "Only analyze telemetry from this service UUID.",
      },
      flagKey: {
        type: "string",
        description:
          "Optional feature flag key to filter to (e.g. 'checkout-v2').",
      },
      onlyRegressions: {
        type: "boolean",
        description:
          "When true, return only flags with statistically significant variant regressions.",
      },
      limit: {
        type: "number",
        description: `Maximum flags to return (default ${DEFAULT_FLAG_LIMIT}, max ${MAX_FLAG_LIMIT}).`,
      },
    },
  },
  requiredPermissions: FEATURE_FLAG_READ_PERMISSIONS,
  execute: async (
    args: JSONObject,
    ctx: ToolContext,
  ): Promise<ToolExecutionResult> => {
    const { startTime, endTime } = ToolArgs.getTimeRange(args, {
      defaultHours: 1,
      maxDays: 7,
    });

    const serviceId: ObjectID | undefined = ToolArgs.getObjectID(
      args,
      "serviceId",
    );
    const flagKey: string | undefined = ToolArgs.getString(args, "flagKey");
    const onlyRegressions: boolean =
      ToolArgs.getBoolean(args, "onlyRegressions") === true;
    const limit: number = ToolArgs.getNumber(args, "limit", {
      defaultValue: DEFAULT_FLAG_LIMIT,
      min: 1,
      max: MAX_FLAG_LIMIT,
    });

    const spanScope: TelemetryReadScope = await ToolArgs.spanScope(
      ctx,
      await TelemetryReadAccess.getScope(Span, ctx.props),
    );
    const serviceFilter: TelemetryServiceFilter = ToolArgs.scopeServiceIds(
      spanScope,
      serviceId,
    );

    // Optional RUM cohort enrichment: fail closed when caller lacks RumSession read access.
    let includeRum: boolean = false;
    let rumFilter: TelemetryServiceFilter = {};
    try {
      const rumScope: TelemetryReadScope = await TelemetryReadAccess.getScope(
        RumSession,
        ctx.props,
      );
      rumFilter = ToolArgs.scopeServiceIds(rumScope, serviceId);
      includeRum = true;
    } catch {
      includeRum = false;
    }

    const analysis: FeatureFlagCohortAnalysisResult =
      await FeatureFlagCohortAnalyzer.analyze({
        projectId: ctx.projectId,
        startTime,
        endTime,
        ...serviceFilter,
        ...(includeRum
          ? {
              includeRum: true,
              rumApplicationIds: rumFilter.serviceIds,
              excludedRumApplicationIds: rumFilter.excludedServiceIds,
            }
          : { includeRum: false }),
        ...(flagKey ? { flagKey } : {}),
        groupByService: true,
        readers: {
          readServiceNames: (
            _projectId: ObjectID,
            serviceIds: Array<string>,
          ): Promise<Dictionary<string>> => {
            return readCallerServiceNames(ctx, serviceIds);
          },
        },
      });

    const filtered: Array<FeatureFlagCohortComparison> = onlyRegressions
      ? analysis.comparisons.filter(
          (comparison: FeatureFlagCohortComparison): boolean => {
            return (
              comparison.verdict === FeatureFlagComparisonVerdict.Regression
            );
          },
        )
      : analysis.comparisons;

    const sliced: Array<FeatureFlagCohortComparison> = filtered.slice(0, limit);
    const rows: Array<JSONObject> = sliced.map(formatComparisonRow);
    const regressionCount: number = sliced.filter(
      (c: FeatureFlagCohortComparison): boolean => {
        return c.verdict === FeatureFlagComparisonVerdict.Regression;
      },
    ).length;

    const emptyMessage: string = flagKey
      ? `No feature flag telemetry found for "${flagKey}" in the selected time range.`
      : onlyRegressions
        ? "No feature-flag-induced regressions detected in the selected time range."
        : "No OpenTelemetry feature_flag.* telemetry found in the selected time range.";

    const serialized: SerializedResult =
      rows.length > 0
        ? ToolResultSerializer.serializeRows(rows)
        : ToolResultSerializer.serializeText(emptyMessage, 0);

    const tableRows: Array<JSONObject> = sliced.map(
      (c: FeatureFlagCohortComparison): JSONObject => {
        const reg: FeatureFlagVariantRegression | undefined = c.regressions[0];
        return {
          flagKey: c.flagKey,
          service: c.serviceName || c.serviceId || "project",
          verdict: c.verdict,
          baseline: c.baselineVariant || "-",
          suspect: reg ? reg.suspectVariant : "-",
          summary: reg ? reg.reasons.join("; ") : c.explanation,
        };
      },
    );

    const columns: Array<AIChatWidgetColumn> = [
      { key: "flagKey", title: translationKey("Flag"), type: "text" },
      { key: "service", title: translationKey("Service"), type: "text" },
      { key: "verdict", title: translationKey("Status"), type: "text" },
      { key: "baseline", title: translationKey("Baseline"), type: "text" },
      { key: "suspect", title: translationKey("Suspect"), type: "text" },
      { key: "summary", title: translationKey("Impact"), type: "text" },
    ];

    return {
      dataForLlm: serialized.text,
      rowCount: serialized.rowCount,
      // In the reader's language (issues #7979, #7980).
      ...citationSentence(AI_TOOL_CITATIONS.featureFlagImpact, {
        flags: countedValue(AI_TOOL_CITATION_PLURALS.flags, sliced.length),
        regressions: countedValue(
          AI_TOOL_CITATION_PLURALS.regressions,
          regressionCount,
        ),
      }),
      citationTarget: {
        type: AIChatCitationTargetType.Traces,
      },
      redactionCount: serialized.redactionCount,
      isTruncated:
        serialized.isTruncated ||
        filtered.length > sliced.length ||
        analysis.truncatedFlags,
      widget:
        tableRows.length > 0
          ? WidgetBuilder.table({
              words: {
                title: aiActionSentence(
                  AI_READ_TELEMETRY_TABLE_TITLES.featureFlagImpact,
                  { count: countFigure(sliced.length) },
                ),
                description: windowSentence(startTime, endTime),
              },
              columns: columns,
              rows: tableRows,
              link: { type: AIChatCitationTargetType.Traces },
            })
          : undefined,
    };
  },
};
