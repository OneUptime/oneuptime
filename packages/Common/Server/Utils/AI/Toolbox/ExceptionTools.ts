import TelemetryException from "../../../../Models/DatabaseModels/TelemetryException";
import { JSONObject } from "../../../../Types/JSON";
import Permission from "../../../../Types/Permission";
import SortOrder from "../../../../Types/BaseDatabase/SortOrder";
import { AIChatCitationTargetType } from "../../../../Types/AI/AIChatTypes";
import { ResolvedStackFrame } from "../../../../Types/Telemetry/SourceMap";
import TelemetryExceptionService from "../../../Services/TelemetryExceptionService";
import QueryHelper from "../../../Types/Database/QueryHelper";
import OneUptimeDate from "../../../../Types/Date";
import ExceptionStackFrameEnricher, {
  EnrichedExceptionStackTrace,
} from "../../Telemetry/ExceptionStackFrameEnricher";
import ToolResultSerializer, { SerializedResult } from "./Serializer";
import WidgetBuilder from "./WidgetBuilder";
import {
  AI_READ_CITATIONS,
  AI_READ_WIDGET_LINES,
  AI_READ_WIDGET_TITLES,
} from "../../../../Types/AI/AIReadTableWords";
import { aiActionSentence } from "../../../../Types/AI/AIActionWords";
import { citationSentence, countFigure } from "./ReadTableWords";
import {
  ObservabilityTool,
  ToolArgs,
  ToolContext,
  ToolExecutionResult,
} from "./ToolTypes";

/*
 * Derived from the model ACL so the tool gate can never drift from RBAC.
 * Resolved lazily rather than at module load: this module is pulled in through
 * the service import graph before the TelemetryException model class is fully
 * wired up, so calling a model method at import time throws a
 * circular-dependency TypeError. By the time a tool actually executes, every
 * module is loaded.
 */
let cachedReadPermissions: Array<Permission> | null = null;
const resolveReadPermissions: () => Array<Permission> =
  (): Array<Permission> => {
    if (!cachedReadPermissions) {
      cachedReadPermissions = new TelemetryException().getReadPermissions();
    }
    return cachedReadPermissions;
  };

const MAX_RESOLVED_FRAMES_IN_SUMMARY: number = 5;
const EXCEPTION_TOOL_ENRICH_TIMEOUT_MS: number = 2500;

function pickLeadFrame(
  frames: Array<ResolvedStackFrame>,
): ResolvedStackFrame | null {
  if (frames.length === 0) {
    return null;
  }

  return (
    frames.find((frame: ResolvedStackFrame): boolean => {
      return frame.resolved && frame.inApp;
    }) ||
    frames.find((frame: ResolvedStackFrame): boolean => {
      return frame.resolved;
    }) ||
    frames.find((frame: ResolvedStackFrame): boolean => {
      return frame.inApp;
    }) ||
    frames[0] ||
    null
  );
}

export const TopExceptionsTool: ObservabilityTool = {
  name: "top_exceptions",
  description:
    "Get the top exceptions (grouped by fingerprint) in this project, sorted by occurrence count. Includes first/last seen timestamps and source-map-resolved stack locations and snippets when available so you can tell if an exception is new, recurring, and where in source code it occurred.",
  inputSchema: {
    type: "object",
    properties: {
      lastSeenWithinHours: {
        type: "number",
        description:
          "Only exceptions last seen within this many hours (default 168 = 7 days, max 720).",
      },
      includeResolved: {
        type: "boolean",
        description: "Include resolved exceptions (default false).",
      },
      limit: {
        type: "number",
        description: "Maximum exception groups to return (default 10, max 25).",
      },
    },
  },
  get requiredPermissions(): Array<Permission> {
    return resolveReadPermissions();
  },
  execute: async (
    args: JSONObject,
    ctx: ToolContext,
  ): Promise<ToolExecutionResult> => {
    const lastSeenWithinHours: number = ToolArgs.getNumber(
      args,
      "lastSeenWithinHours",
      { defaultValue: 168, min: 1, max: 720 },
    );
    const includeResolved: boolean =
      ToolArgs.getBoolean(args, "includeResolved") ?? false;
    const limit: number = ToolArgs.getNumber(args, "limit", {
      defaultValue: 10,
      min: 1,
      max: 25,
    });

    const since: Date = OneUptimeDate.addRemoveHours(
      OneUptimeDate.getCurrentDate(),
      -1 * lastSeenWithinHours,
    );

    const query: JSONObject = {
      lastSeenAt: QueryHelper.greaterThanEqualTo(since),
    };

    if (!includeResolved) {
      query["isResolved"] = false;
    }

    const exceptions: Array<TelemetryException> =
      await TelemetryExceptionService.findBy({
        query: query as never,
        select: {
          _id: true,
          message: true,
          exceptionType: true,
          fingerprint: true,
          occuranceCount: true,
          firstSeenAt: true,
          lastSeenAt: true,
          isResolved: true,
          primaryEntityId: true,
          stackTrace: true,
          firstSeenInRelease: true,
          lastSeenInRelease: true,
        },
        sort: {
          occuranceCount: SortOrder.Descending,
        },
        limit: limit,
        skip: 0,
        props: ctx.props,
      });

    const enrichments: Array<EnrichedExceptionStackTrace> = exceptions.some(
      (exception: TelemetryException): boolean => {
        return Boolean(exception.stackTrace && exception.stackTrace.trim());
      },
    )
      ? await ExceptionStackFrameEnricher.enrichBatch(
          exceptions.map((exception: TelemetryException) => {
            return {
              projectId: ctx.projectId,
              serviceId: exception.primaryEntityId || null,
              serviceVersion: exception.lastSeenInRelease || null,
              fallbackServiceVersion: exception.firstSeenInRelease || null,
              stackTrace: exception.stackTrace || null,
              includeSnippets: true,
            };
          }),
          { totalTimeoutMs: EXCEPTION_TOOL_ENRICH_TIMEOUT_MS },
        )
      : [];

    const widgetRows: Array<JSONObject> = exceptions.map(
      (exception: TelemetryException) => {
        return {
          id: exception.id?.toString(),
          type: exception.exceptionType,
          message: exception.message,
          occurrences: exception.occuranceCount,
          firstSeenAt: exception.firstSeenAt,
          lastSeenAt: exception.lastSeenAt,
          isResolved: exception.isResolved,
          fingerprint: exception.fingerprint,
        };
      },
    );

    const llmRows: Array<JSONObject> = exceptions.map(
      (_exception: TelemetryException, index: number): JSONObject => {
        const base: JSONObject = { ...widgetRows[index]! };
        const enriched: EnrichedExceptionStackTrace | undefined =
          enrichments[index];

        if (!enriched || enriched.frames.length === 0) {
          return base;
        }

        const leadFrame: ResolvedStackFrame | null = pickLeadFrame(
          enriched.frames,
        );

        if (leadFrame) {
          base["topFrame"] =
            ExceptionStackFrameEnricher.formatFrameLocation(leadFrame);
        }

        if (enriched.resolvedCount > 0) {
          const summaryFrames: Array<ResolvedStackFrame> = enriched.frames
            .filter((frame: ResolvedStackFrame): boolean => {
              return frame.resolved || frame.inApp;
            })
            .slice(0, MAX_RESOLVED_FRAMES_IN_SUMMARY);

          if (summaryFrames.length > 0) {
            base["resolvedFrames"] = summaryFrames
              .map((frame: ResolvedStackFrame): string => {
                return ExceptionStackFrameEnricher.formatFrameLocation(frame);
              })
              .join("; ");
          }

          const snippetText: string =
            ExceptionStackFrameEnricher.formatSourceSnippets(enriched.frames, {
              maxSnippets: 1,
              maxLinesPerSnippet: 5,
            });

          if (snippetText) {
            base["sourceSnippet"] = snippetText;
          }
        }

        return base;
      },
    );

    const serialized: SerializedResult =
      ToolResultSerializer.serializeRows(llmRows);

    return {
      dataForLlm: serialized.text,
      rowCount: serialized.rowCount,
      // In the reader's language (issue #7980).
      ...citationSentence(AI_READ_CITATIONS.topExceptions, {
        hours: countFigure(lastSeenWithinHours),
        count: countFigure(serialized.rowCount),
      }),
      citationTarget: {
        type: AIChatCitationTargetType.Exceptions,
      },
      redactionCount: serialized.redactionCount,
      isTruncated: serialized.isTruncated,
      widget:
        widgetRows.length > 0
          ? WidgetBuilder.exceptionList({
              // In the reader's language (issue #8312).
              words: {
                title: aiActionSentence(AI_READ_WIDGET_TITLES.topExceptions, {
                  count: countFigure(widgetRows.length),
                }),
                description: aiActionSentence(
                  AI_READ_WIDGET_LINES.exceptionsInHours,
                  { hours: countFigure(lastSeenWithinHours) },
                ),
              },
              items: widgetRows,
              link: { type: AIChatCitationTargetType.Exceptions },
            })
          : undefined,
    };
  },
};
