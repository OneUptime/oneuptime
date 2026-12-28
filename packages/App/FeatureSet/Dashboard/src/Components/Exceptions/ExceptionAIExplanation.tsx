import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import OneUptimeDate from "Common/Types/Date";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import {
  ExceptionAIExplanation as ExceptionAIExplanationValue,
  ExceptionExplanationCategory,
  ExceptionExplanationConfidence,
  ExceptionExplanationFrame,
  readExceptionAIExplanation,
} from "Common/Types/Telemetry/ExceptionAIExplanation";
import {
  createInitialTelemetryAiSteps,
  EXCEPTION_EXPLAIN_STEP_ORDER,
  markRunningStepsFailed,
  readTelemetryAiProgressSteps,
  TelemetryAiProgressStep,
  TelemetryAiStepId,
  TelemetryAiStepStatus,
  upsertTelemetryAiProgressStep,
} from "Common/Types/Telemetry/TelemetryAiProgress";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import { ErrorInSentence } from "Common/UI/Components/ErrorMessage/ErrorSentence";
import Icon from "Common/UI/Components/Icon/Icon";
import LazyMarkdownViewer from "Common/UI/Components/Markdown.tsx/LazyMarkdownViewer";
import Pill from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import Navigation from "Common/UI/Utils/Navigation";
import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";
import useClipboardCopy, {
  ClipboardCopy,
} from "Common/UI/Utils/UseClipboardCopy";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  MutableRefObject,
  ReactElement,
  useEffect,
  useRef,
  useState,
} from "react";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import { splitFilePath } from "../../Utils/StackTracePresentation";
import {
  isTelemetryAiAbortError,
  postTelemetryAiStream,
} from "../../Utils/TelemetryAiStream";
import useAiOffered from "../../Utils/UseAiOffered";
import InvestigationStatusBadge from "../AI/InvestigationStatusBadge";
import { openAskAi } from "../AIChat/AskAiEvents";
import TelemetryAiActivityPanel, {
  TelemetryAiCheckedTrail,
} from "./TelemetryAiActivityPanel";

/*
 * WHAT HAPPENED, ON THE EXCEPTION'S OVERVIEW.
 *
 * OneUptime AI's explanation of the exception - what went wrong, the likely
 * root cause and a suggested fix - at the top of the page a person opens to
 * triage it, written on request from the stack trace, the trace and logs of
 * the latest occurrence and the deploys around it (ExceptionExplainer). It
 * is kept on the exception, so the next person reads it at once. While it
 * runs, the card streams real-time progress events from the server showing
 * every telemetry source OneUptime AI is checking and what it found. From the
 * answer, one click opens the exception's Fix with AI page, asks OneUptime AI
 * a follow-up, copies the summary, or refreshes the explanation.
 *
 * Not offered while the project's AI is off (useAiOffered).
 *
 * The model wrote this from telemetry anyone can send, so its Markdown is
 * shown in safe mode: no link that navigates, no image that loads - a
 * message crafted to steer the model can exfiltrate nothing through it.
 */

export const EXPLAIN_ROUTE_PREFIX: string =
  "/telemetry-exception/ai-explanation";

const CONFIDENCE_LABELS: Record<ExceptionExplanationConfidence, string> = {
  [ExceptionExplanationConfidence.High]: translationKey("High confidence"),
  [ExceptionExplanationConfidence.Medium]: translationKey("Medium confidence"),
  [ExceptionExplanationConfidence.Low]: translationKey("Low confidence"),
};

const CONFIDENCE_TONES: Record<ExceptionExplanationConfidence, PillTone> = {
  [ExceptionExplanationConfidence.High]: PillTone.Success,
  [ExceptionExplanationConfidence.Medium]: PillTone.Warning,
  [ExceptionExplanationConfidence.Low]: PillTone.Neutral,
};

const CATEGORY_LABELS: Record<ExceptionExplanationCategory, string> = {
  [ExceptionExplanationCategory.Code]: translationKey("In the code"),
  [ExceptionExplanationCategory.Dependency]: translationKey("In a dependency"),
  [ExceptionExplanationCategory.Infrastructure]: translationKey(
    "In the infrastructure",
  ),
  [ExceptionExplanationCategory.UserInput]: translationKey("Bad input"),
  [ExceptionExplanationCategory.Configuration]: translationKey(
    "In the configuration",
  ),
  [ExceptionExplanationCategory.Unknown]: translationKey("Cause unclear"),
};

const INSPECTED_SIGNALS: ReadonlyArray<{ icon: IconProp; label: string }> = [
  { icon: IconProp.Code, label: translationKey("Stack trace") },
  { icon: IconProp.FlowDiagram, label: translationKey("Linked trace") },
  { icon: IconProp.Logs, label: translationKey("Surrounding logs") },
  { icon: IconProp.Clock, label: translationKey("Recent deploys") },
];

// "src/cart.ts:42 in checkout", as the stack trace names the frame.
export function formatSuspectFrame(frame: ExceptionExplanationFrame): string {
  return `${frame.file}${frame.line ? `:${frame.line}` : ""}${
    frame.function ? ` in ${frame.function}` : ""
  }`;
}

// Plain-text summary formatted cleanly for pasting into Slack, tickets, or PRs.
export function formatExplanationForClipboard(
  explanation: ExceptionAIExplanationValue,
): string {
  const parts: Array<string> = [explanation.summary];

  if (explanation.rootCause) {
    parts.push(`Likely root cause:\n${explanation.rootCause}`);
  }

  if (explanation.suggestedFix) {
    parts.push(`Suggested fix:\n${explanation.suggestedFix}`);
  }

  if (explanation.suspectFrames.length > 0) {
    parts.push(
      `Where to look:\n${explanation.suspectFrames
        .map((frame: ExceptionExplanationFrame): string => {
          return `- ${formatSuspectFrame(frame)}`;
        })
        .join("\n")}`,
    );
  }

  if (explanation.nextSteps.length > 0) {
    parts.push(
      `Next steps:\n${explanation.nextSteps
        .map((step: string, index: number): string => {
          return `${index + 1}. ${step}`;
        })
        .join("\n")}`,
    );
  }

  return parts.join("\n\n");
}

/*
 * The question Ask AI opens with: about this exception (the page it is on
 * tells Ask AI which one), picking up where the explanation left off.
 */
export function getFollowUpPrompt(
  explanation: ExceptionAIExplanationValue,
): string {
  return `About this exception: ${explanation.summary} What else should I check to confirm the root cause, and is the suggested fix safe to ship?`;
}

export interface ComponentProps {
  telemetryExceptionId: ObjectID;
  // What the exception holds already: the explanation and when it was written.
  aiExplanation?: unknown;
  aiExplanationGeneratedAt?: Date | undefined;
}

const ExceptionAIExplanation: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const isAiOffered: boolean = useAiOffered();
  const clipboardCopy: ClipboardCopy = useClipboardCopy();

  const [explanation, setExplanation] =
    useState<ExceptionAIExplanationValue | null>(
      readExceptionAIExplanation(props.aiExplanation),
    );
  const [generatedAt, setGeneratedAt] = useState<Date | undefined>(
    props.aiExplanationGeneratedAt,
  );
  const [isExplaining, setIsExplaining] = useState<boolean>(false);
  const [startedAtMs, setStartedAtMs] = useState<number | undefined>(undefined);
  const [progressSteps, setProgressSteps] = useState<
    Array<TelemetryAiProgressStep>
  >([]);
  const [completedSteps, setCompletedSteps] = useState<
    Array<TelemetryAiProgressStep>
  >([]);
  const [error, setError] = useState<string | undefined>(undefined);

  const abortControllerRef: MutableRefObject<AbortController | null> =
    useRef<AbortController | null>(null);
  const isMountedRef: MutableRefObject<boolean> = useRef<boolean>(true);

  useEffect(() => {
    isMountedRef.current = true;

    return () => {
      isMountedRef.current = false;
      abortControllerRef.current?.abort();
    };
  }, []);

  if (!isAiOffered) {
    return <></>;
  }

  const cancelExplain: () => void = (): void => {
    abortControllerRef.current?.abort();
    abortControllerRef.current = null;
    setIsExplaining(false);
    setProgressSteps([]);
  };

  const explain: () => Promise<void> = async (): Promise<void> => {
    abortControllerRef.current?.abort();
    const controller: AbortController = new AbortController();
    abortControllerRef.current = controller;

    const initialSteps: Array<TelemetryAiProgressStep> =
      upsertTelemetryAiProgressStep(
        createInitialTelemetryAiSteps(EXCEPTION_EXPLAIN_STEP_ORDER),
        {
          id: TelemetryAiStepId.ReadException,
          status: TelemetryAiStepStatus.Running,
        },
      );
    let latestSteps: Array<TelemetryAiProgressStep> = initialSteps;

    setIsExplaining(true);
    setStartedAtMs(Date.now());
    setProgressSteps(initialSteps);
    setError(undefined);

    try {
      const data: JSONObject = await postTelemetryAiStream({
        url: URL.fromString(APP_API_URL.toString()).addRoute(
          `${EXPLAIN_ROUTE_PREFIX}/${props.telemetryExceptionId.toString()}`,
        ),
        data: {},
        headers: ModelAPI.getCommonHeaders(),
        signal: controller.signal,
        onStep: (step: TelemetryAiProgressStep): void => {
          if (!isMountedRef.current || controller.signal.aborted) {
            return;
          }

          latestSteps = upsertTelemetryAiProgressStep(latestSteps, step);
          setProgressSteps(latestSteps);
        },
      });

      if (!isMountedRef.current || controller.signal.aborted) {
        return;
      }

      const next: ExceptionAIExplanationValue | null =
        readExceptionAIExplanation(data["explanation"]);

      if (!next) {
        throw new Error(
          translator.translateText(
            "OneUptime AI did not return an explanation. Please try again.",
          ) as string,
        );
      }

      const returnedSteps: Array<TelemetryAiProgressStep> =
        readTelemetryAiProgressSteps(data["steps"]);
      const recordedSteps: Array<TelemetryAiProgressStep> =
        returnedSteps.length > 0
          ? returnedSteps
          : latestSteps.filter((step: TelemetryAiProgressStep): boolean => {
              return step.status === TelemetryAiStepStatus.Done;
            });

      setExplanation(next);
      setGeneratedAt(
        data["generatedAt"]
          ? new Date(data["generatedAt"] as string)
          : OneUptimeDate.getCurrentDate(),
      );
      setCompletedSteps(recordedSteps);
      setProgressSteps([]);
    } catch (err) {
      if (
        !isMountedRef.current ||
        controller.signal.aborted ||
        isTelemetryAiAbortError(err)
      ) {
        return;
      }

      const failedTrail: Array<TelemetryAiProgressStep> =
        markRunningStepsFailed(latestSteps).filter(
          (step: TelemetryAiProgressStep): boolean => {
            return step.status !== TelemetryAiStepStatus.Pending;
          },
        );

      if (failedTrail.length > 1) {
        setCompletedSteps(failedTrail);
      }

      setProgressSteps([]);
      setError(API.getFriendlyMessage(err));
    } finally {
      if (abortControllerRef.current === controller) {
        abortControllerRef.current = null;
      }

      if (isMountedRef.current) {
        setIsExplaining(false);
      }
    }
  };

  const openFixPage: () => void = (): void => {
    Navigation.navigate(
      RouteUtil.populateRouteParams(
        RouteMap[PageMap.EXCEPTIONS_VIEW_AI_ASSISTANCE] as Route,
        { modelId: props.telemetryExceptionId },
      ),
    );
  };

  const errorNote: ReactElement = error ? (
    <div
      className="flex items-start gap-2.5 rounded-lg border border-red-200 bg-red-50 px-3.5 py-2.5 text-sm text-red-700"
      role="alert"
      data-testid="exception-ai-explanation-error"
    >
      <Icon
        icon={IconProp.Alert}
        className="mt-0.5 h-4 w-4 flex-shrink-0 text-red-600"
      />
      <p className="min-w-0 flex-1 break-words">
        <ErrorInSentence message={error} showWhereToLook={true} />
      </p>
    </div>
  ) : (
    <></>
  );

  if (!explanation) {
    const headerRight: ReactElement = isExplaining ? (
      <InvestigationStatusBadge
        text="Explaining…"
        indicator="live"
        ariaLabel="Explanation status"
        testId="exception-ai-explanation-status"
      />
    ) : (
      <Button
        title="Explain with OneUptime AI"
        icon={IconProp.Sparkles}
        buttonStyle={ButtonStyleType.PRIMARY}
        buttonSize={ButtonSize.Small}
        dataTestId="exception-ai-explain"
        onClick={() => {
          void explain();
        }}
      />
    );

    return (
      <Card
        title="What happened"
        description="OneUptime AI reads the stack trace, the trace and logs of the latest occurrence, and recent deploys, and explains what went wrong and how to fix it."
        rightElement={headerRight}
      >
        <div className="space-y-3" data-testid="exception-ai-explanation-empty">
          {isExplaining ? (
            <TelemetryAiActivityPanel
              steps={progressSteps}
              fallbackTitle={translationKey("Explaining this exception…")}
              startedAtMs={startedAtMs}
              onCancel={cancelExplain}
              dataTestId="exception-ai-explanation-progress"
            />
          ) : (
            <div className="flex flex-wrap items-center justify-between gap-x-6 gap-y-3 rounded-xl border border-gray-200/80 bg-gray-50/70 px-4 py-3">
              <div className="flex flex-wrap items-center gap-x-5 gap-y-2">
                {INSPECTED_SIGNALS.map(
                  (signal: { icon: IconProp; label: string }): ReactElement => {
                    return (
                      <span
                        key={signal.label}
                        className="inline-flex items-center gap-1.5 text-xs font-medium text-gray-600"
                      >
                        <Icon
                          icon={signal.icon}
                          className="h-3.5 w-3.5 flex-shrink-0 text-gray-500"
                        />
                        <span>{translator.translateText(signal.label)}</span>
                      </span>
                    );
                  },
                )}
              </div>
              <p className="text-xs text-gray-500">
                {translator.translateText(
                  "Saved on this exception for your team once written.",
                )}
              </p>
            </div>
          )}
          {errorNote}
          {!isExplaining && error && completedSteps.length > 0 ? (
            <TelemetryAiCheckedTrail steps={completedSteps} />
          ) : (
            <></>
          )}
        </div>
      </Card>
    );
  }

  const headerBadges: ReactElement = isExplaining ? (
    <InvestigationStatusBadge
      text="Explaining…"
      indicator="live"
      ariaLabel="Explanation status"
      testId="exception-ai-explanation-status"
    />
  ) : (
    <div className="flex flex-wrap items-center gap-1.5">
      <Pill
        dataTestId="exception-ai-explanation-confidence"
        text={CONFIDENCE_LABELS[explanation.confidence]}
        tone={CONFIDENCE_TONES[explanation.confidence]}
        icon={IconProp.Sparkles}
      />
      <Pill
        dataTestId="exception-ai-explanation-category"
        text={CATEGORY_LABELS[explanation.category]}
        tone={PillTone.Neutral}
        isDotHidden={true}
      />
    </div>
  );

  const hasBothFramesAndNextSteps: boolean =
    explanation.suspectFrames.length > 0 && explanation.nextSteps.length > 0;

  return (
    <Card
      title="What happened"
      description={
        generatedAt
          ? translator.translateTemplate("Written by OneUptime AI {{time}}.", {
              time: OneUptimeDate.fromNow(new Date(generatedAt)),
            })
          : translator.translateText("Written by OneUptime AI.")
      }
      rightElement={headerBadges}
    >
      <div className="space-y-4" data-testid="exception-ai-explanation">
        {isExplaining ? (
          <TelemetryAiActivityPanel
            steps={progressSteps}
            fallbackTitle={translationKey("Refreshing explanation…")}
            startedAtMs={startedAtMs}
            onCancel={cancelExplain}
            dataTestId="exception-ai-explanation-progress"
          />
        ) : (
          <></>
        )}

        <div
          className={
            isExplaining
              ? "space-y-4 opacity-50 transition-opacity"
              : "space-y-4"
          }
        >
          <p
            className="text-base font-medium leading-6 text-gray-900"
            data-testid="exception-ai-explanation-summary"
          >
            {explanation.summary}
          </p>

          {explanation.rootCause || explanation.suggestedFix ? (
            <div className="grid grid-cols-1 gap-4 lg:grid-cols-2">
              {explanation.rootCause ? (
                <section
                  data-testid="exception-ai-explanation-root-cause"
                  className="rounded-xl border border-gray-200/80 bg-gray-50/50 p-4"
                >
                  <h3 className="flex items-center gap-1.5 text-xs font-semibold uppercase tracking-wide text-gray-600">
                    <Icon
                      icon={IconProp.Search}
                      className="h-3.5 w-3.5 flex-shrink-0 text-gray-500"
                    />
                    <span>{translator.translateText("Likely root cause")}</span>
                  </h3>
                  <div className="mt-2 text-sm leading-6 text-gray-700">
                    <LazyMarkdownViewer
                      text={explanation.rootCause}
                      safeMode={true}
                    />
                  </div>
                </section>
              ) : (
                <></>
              )}
              {explanation.suggestedFix ? (
                <section
                  data-testid="exception-ai-explanation-fix"
                  className="rounded-xl border border-gray-200/80 bg-gray-50/50 p-4"
                >
                  <h3 className="flex items-center gap-1.5 text-xs font-semibold uppercase tracking-wide text-gray-600">
                    <Icon
                      icon={IconProp.WrenchScrewdriver}
                      className="h-3.5 w-3.5 flex-shrink-0 text-gray-500"
                    />
                    <span>{translator.translateText("Suggested fix")}</span>
                  </h3>
                  <div className="mt-2 text-sm leading-6 text-gray-700">
                    <LazyMarkdownViewer
                      text={explanation.suggestedFix}
                      safeMode={true}
                    />
                  </div>
                </section>
              ) : (
                <></>
              )}
            </div>
          ) : (
            <></>
          )}

          {explanation.suspectFrames.length > 0 ||
          explanation.nextSteps.length > 0 ? (
            <div
              className={
                hasBothFramesAndNextSteps
                  ? "grid grid-cols-1 gap-4 lg:grid-cols-2"
                  : "space-y-4"
              }
            >
              {explanation.suspectFrames.length > 0 ? (
                <section data-testid="exception-ai-explanation-frames">
                  <h3 className="text-xs font-semibold uppercase tracking-wide text-gray-500">
                    {translator.translateText("Where to look")}
                  </h3>
                  <ul className="mt-2 space-y-1.5">
                    {explanation.suspectFrames.map(
                      (
                        frame: ExceptionExplanationFrame,
                        index: number,
                      ): ReactElement => {
                        const { directory, fileName } = splitFilePath(
                          frame.file,
                        );

                        const fileSlot: ReactElement = (
                          <bdi dir="ltr" className="font-mono">
                            {directory ? (
                              <span className="text-gray-500">{directory}</span>
                            ) : (
                              <></>
                            )}
                            <span className="font-semibold text-gray-900">
                              {fileName}
                            </span>
                            {frame.line ? (
                              <span className="font-semibold text-indigo-700">
                                :{frame.line}
                              </span>
                            ) : (
                              <></>
                            )}
                          </bdi>
                        );

                        return (
                          <li
                            key={`${frame.file}-${index}`}
                            className="flex items-center gap-2 rounded-lg border border-gray-200/80 bg-gray-50/60 px-3 py-1.5 font-mono text-xs text-gray-800"
                          >
                            <Icon
                              icon={IconProp.Code}
                              className="h-3.5 w-3.5 flex-shrink-0 text-gray-500"
                            />
                            <span
                              className="min-w-0 flex-1 [overflow-wrap:anywhere]"
                              title={formatSuspectFrame(frame)}
                            >
                              {frame.function ? (
                                <TranslatedSentence
                                  template="{{file}} in {{function}}"
                                  slots={{
                                    file: fileSlot,
                                    function: (
                                      <bdi
                                        dir="ltr"
                                        className="font-mono font-medium text-gray-800"
                                      >
                                        {frame.function}
                                      </bdi>
                                    ),
                                  }}
                                  renderText={(text: string): ReactElement => {
                                    return (
                                      <span className="text-gray-500">
                                        {text}
                                      </span>
                                    );
                                  }}
                                />
                              ) : (
                                fileSlot
                              )}
                            </span>
                          </li>
                        );
                      },
                    )}
                  </ul>
                </section>
              ) : (
                <></>
              )}

              {explanation.nextSteps.length > 0 ? (
                <section data-testid="exception-ai-explanation-next-steps">
                  <h3 className="text-xs font-semibold uppercase tracking-wide text-gray-500">
                    {translator.translateText("Next steps")}
                  </h3>
                  <ol className="mt-2 space-y-2">
                    {explanation.nextSteps.map(
                      (step: string, index: number): ReactElement => {
                        return (
                          <li
                            key={index}
                            className="flex items-start gap-2.5 text-sm leading-5 text-gray-700"
                          >
                            <span className="mt-0.5 flex h-5 w-5 flex-shrink-0 items-center justify-center rounded-full bg-indigo-50 text-xs font-semibold tabular-nums text-indigo-700 ring-1 ring-inset ring-indigo-600/20">
                              {translator.formatNumber(index + 1)}
                            </span>
                            <span className="min-w-0 flex-1 break-words">
                              {step}
                            </span>
                          </li>
                        );
                      },
                    )}
                  </ol>
                </section>
              ) : (
                <></>
              )}
            </div>
          ) : (
            <></>
          )}
        </div>

        <div className="flex flex-wrap items-center gap-2 border-t border-gray-100 pt-4">
          <Button
            title="Fix with AI"
            icon={IconProp.Sparkles}
            buttonStyle={ButtonStyleType.PRIMARY}
            buttonSize={ButtonSize.Small}
            dataTestId="exception-ai-explanation-fix-pr"
            onClick={openFixPage}
          />
          <Button
            title="Ask a follow-up"
            icon={IconProp.Chat}
            buttonStyle={ButtonStyleType.NORMAL}
            buttonSize={ButtonSize.Small}
            dataTestId="exception-ai-explanation-ask"
            onClick={() => {
              openAskAi({ prompt: getFollowUpPrompt(explanation) });
            }}
          />
          <Button
            title={isExplaining ? "Explaining…" : "Explain again"}
            icon={IconProp.Refresh}
            buttonStyle={ButtonStyleType.OUTLINE}
            buttonSize={ButtonSize.Small}
            isLoading={isExplaining}
            disabled={isExplaining}
            dataTestId="exception-ai-explanation-regenerate"
            onClick={() => {
              void explain();
            }}
          />
          <Button
            title={
              clipboardCopy.isCopied
                ? "Copied"
                : clipboardCopy.isFailed
                  ? "Copy failed"
                  : "Copy summary"
            }
            icon={clipboardCopy.isCopied ? IconProp.Check : IconProp.Copy}
            buttonStyle={ButtonStyleType.OUTLINE}
            buttonSize={ButtonSize.Small}
            dataTestId="exception-ai-explanation-copy"
            onClick={() => {
              void clipboardCopy.copy(
                formatExplanationForClipboard(explanation),
              );
            }}
          />
        </div>

        {!isExplaining && completedSteps.length > 0 ? (
          <TelemetryAiCheckedTrail steps={completedSteps} />
        ) : (
          <></>
        )}
        {errorNote}
      </div>
    </Card>
  );
};

export default ExceptionAIExplanation;
