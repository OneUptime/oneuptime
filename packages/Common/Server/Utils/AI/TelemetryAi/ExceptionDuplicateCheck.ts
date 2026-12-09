import TelemetryException from "../../../../Models/DatabaseModels/TelemetryException";
import DatabaseCommonInteractionProps from "../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import OneUptimeDate from "../../../../Types/Date";
import BadDataException from "../../../../Types/Exception/BadDataException";
import ObjectID from "../../../../Types/ObjectID";
import {
  DuplicateVerdict,
  readDuplicateVerdicts,
  SimilarException,
} from "../../../../Types/Telemetry/SimilarExceptions";
import {
  TelemetryAiProgressCallback,
  TelemetryAiStepId,
  TelemetryAiStepStatus,
} from "../../../../Types/Telemetry/TelemetryAiProgress";
import { JSONArray, JSONObject } from "../../../../Types/JSON";
import AiAnswerCache from "./AiAnswerCache";
import AIService, {
  AILogRequest,
  AILogResponse,
  INTERACTIVE_AI_GENERATION_TIMEOUT_IN_MS,
} from "../../../Services/AIService";
import SimilarExceptionsReader, {
  SimilarExceptionsWithEvidence,
} from "../../Telemetry/SimilarExceptionsReader";
import AiContextReader from "../AiContext/AiContextReader";
import { withAiContext } from "../AiContext/AiContextPrompt";
import {
  buildExceptionDuplicateCheckPrompt,
  DuplicateCheckException,
  EXCEPTION_DUPLICATE_CHECK_SYSTEM_PROMPT,
  parseExceptionDuplicateCheckResponse,
} from "./ExceptionDuplicateCheckPrompt";

/*
 * ARE THESE THE SAME BUG? ONEUPTIME AI DECIDES FOR AN EXCEPTION'S SIMILAR
 * EXCEPTIONS.
 *
 * The similar exceptions are found as the person asking
 * (SimilarExceptionsReader), and OneUptime AI reads their types, messages
 * and top frames next to the exception's and says, for each, whether it is
 * a duplicate, related or different, and why (ExceptionDuplicateCheckPrompt).
 * With none similar, no model is asked. The project's AI switch is asked
 * after the person's own reads, and the call goes through
 * AIService.executeWithLogging: Enable AI, credits, daily limits, billing
 * and the AI log apply. The verdicts are not kept.
 */

export const EXCEPTION_DUPLICATE_CHECK_FEATURE: string =
  "ExceptionDuplicateCheck";
export const EXCEPTION_DUPLICATE_CHECK_CACHE_NAMESPACE: string =
  "exception-ai-duplicate-check";
// A week: whether two exceptions are the same bug does not change daily.
export const EXCEPTION_DUPLICATE_CHECK_CACHE_SECONDS: number = 7 * 24 * 60 * 60;

export interface ExceptionDuplicateCheckResult {
  similar: Array<SimilarException>;
  verdicts: Array<DuplicateVerdict>;
  generatedAt: Date;
}

function toCheckException(
  exception: TelemetryException,
): DuplicateCheckException {
  return {
    telemetryExceptionId: exception.id?.toString() || "",
    exceptionType: exception.exceptionType || "",
    message: exception.message || "",
    stackTrace: exception.stackTrace || "",
    occurrenceCount: exception.occuranceCount || 0,
    isResolved: Boolean(exception.isResolved),
    isArchived: Boolean(exception.isArchived),
  };
}

export default class ExceptionDuplicateChecker {
  public static async check(data: {
    telemetryExceptionId: ObjectID;
    props: DatabaseCommonInteractionProps;
    onProgress?: TelemetryAiProgressCallback | undefined;
  }): Promise<ExceptionDuplicateCheckResult> {
    data.onProgress?.({
      id: TelemetryAiStepId.ReadSimilarExceptions,
      status: TelemetryAiStepStatus.Running,
    });

    const found: SimilarExceptionsWithEvidence =
      await SimilarExceptionsReader.findWithEvidence(data);

    const similar: Array<SimilarException> = found.similar.map(
      (entry: { similar: SimilarException }): SimilarException => {
        return entry.similar;
      },
    );

    data.onProgress?.({
      id: TelemetryAiStepId.ReadSimilarExceptions,
      status: TelemetryAiStepStatus.Done,
      detail: {
        count: similar.length,
      },
    });

    if (similar.length === 0) {
      data.onProgress?.({
        id: TelemetryAiStepId.CompareExceptions,
        status: TelemetryAiStepStatus.Skipped,
      });

      return {
        similar,
        verdicts: [],
        generatedAt: OneUptimeDate.getCurrentDate(),
      };
    }

    const projectId: ObjectID = found.target.projectId!;

    // After the person's own reads: see ExceptionDigester.
    await AIService.assertProjectAIEnabled(projectId);

    /*
     * The same exception and the same similar ones, with the same counts,
     * as the last check: the same verdicts, kept (AiAnswerCache) -
     * checking again spends nothing until a new occurrence arrives.
     */
    const cacheKey: string = ExceptionDuplicateChecker.getCacheKey(found);
    const cached: JSONObject | null = await AiAnswerCache.get(
      EXCEPTION_DUPLICATE_CHECK_CACHE_NAMESPACE,
      cacheKey,
    );

    if (cached) {
      const ids: Set<string> = new Set<string>(
        similar.map((entry: SimilarException): string => {
          return entry.telemetryExceptionId;
        }),
      );
      const generatedAt: Date = new Date(String(cached["generatedAt"] || ""));
      const cachedVerdicts: Array<DuplicateVerdict> = readDuplicateVerdicts(
        cached["verdicts"],
      ).filter((verdict: DuplicateVerdict): boolean => {
        return ids.has(verdict.telemetryExceptionId);
      });

      data.onProgress?.({
        id: TelemetryAiStepId.CompareExceptions,
        status: TelemetryAiStepStatus.Done,
        detail: {
          count: cachedVerdicts.length,
          fromCache: true,
        },
      });

      return {
        similar,
        // Only about the exceptions listed now.
        verdicts: cachedVerdicts,
        generatedAt: Number.isNaN(generatedAt.getTime())
          ? OneUptimeDate.getCurrentDate()
          : generatedAt,
      };
    }

    data.onProgress?.({
      id: TelemetryAiStepId.CompareExceptions,
      status: TelemetryAiStepStatus.Running,
      detail: {
        count: similar.length,
      },
    });

    const candidates: Array<DuplicateCheckException> = found.similar.map(
      (entry: { exception: TelemetryException }): DuplicateCheckException => {
        return toCheckException(entry.exception);
      },
    );

    const request: AILogRequest = {
      projectId,
      feature: EXCEPTION_DUPLICATE_CHECK_FEATURE,
      messages: [
        {
          role: "system",
          content: withAiContext(
            EXCEPTION_DUPLICATE_CHECK_SYSTEM_PROMPT,
            await AiContextReader.read({ projectId }),
          ),
        },
        {
          role: "user",
          content: buildExceptionDuplicateCheckPrompt({
            target: toCheckException(found.target),
            candidates,
          }),
        },
      ],
      maxTokens: 1000,
      temperature: 0.1,
      requestTimeoutInMs: INTERACTIVE_AI_GENERATION_TIMEOUT_IN_MS,
      requestRetries: 0,
      storeContentPreviews: false,
    };

    if (data.props.userId) {
      request.userId = data.props.userId;
    }

    const response: AILogResponse = await AIService.executeWithLogging(request);

    const verdicts: Array<DuplicateVerdict> | null =
      parseExceptionDuplicateCheckResponse(response.content, candidates);

    if (!verdicts) {
      throw new BadDataException(
        "OneUptime AI did not return an answer. Please try again.",
      );
    }

    const generatedAt: Date = OneUptimeDate.getCurrentDate();

    await AiAnswerCache.set({
      namespace: EXCEPTION_DUPLICATE_CHECK_CACHE_NAMESPACE,
      key: cacheKey,
      value: {
        verdicts: verdicts as unknown as JSONArray,
        generatedAt: generatedAt.toISOString(),
      },
      expiresInSeconds: EXCEPTION_DUPLICATE_CHECK_CACHE_SECONDS,
    });

    data.onProgress?.({
      id: TelemetryAiStepId.CompareExceptions,
      status: TelemetryAiStepStatus.Done,
      detail: {
        count: verdicts.length,
      },
    });

    return {
      similar,
      verdicts,
      generatedAt,
    };
  }

  /*
   * What a check is written from: the exception and each similar one,
   * with their occurrence counts and states.
   */
  public static getCacheKey(found: SimilarExceptionsWithEvidence): string {
    const describe: (exception: TelemetryException) => string = (
      exception: TelemetryException,
    ): string => {
      return [
        exception.id?.toString() || "",
        String(exception.occuranceCount || 0),
        exception.isResolved ? "resolved" : "",
        exception.isArchived ? "archived" : "",
      ].join("|");
    };

    return AiAnswerCache.key([
      found.target.projectId?.toString() || "",
      describe(found.target),
      ...found.similar.map((entry: { exception: TelemetryException }) => {
        return describe(entry.exception);
      }),
    ]);
  }
}
