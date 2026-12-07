import IconProp from "Common/Types/Icon/IconProp";
import {
  TelemetryAiProgressStep,
  TelemetryAiStepDetail,
  TelemetryAiStepId,
  TelemetryAiStepStatus,
} from "Common/Types/Telemetry/TelemetryAiProgress";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import Icon from "Common/UI/Components/Icon/Icon";
import {
  PluralTemplate,
  translationKey,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";
import { renderInvestigationStatusIndicator } from "../AI/InvestigationStatusBadge";

/*
 * LIVE ACTIVITY FEED FOR TELEMETRY AI ACTIONS.
 *
 * Replaces the opaque "Explaining... / This can take up to a minute." spinner
 * with a truthful, step-by-step live view of every real backend query and LLM
 * step as it executes, with real evidence counts, a calm elapsed clock, and a
 * Cancel button. Once complete, TelemetryAiCheckedTrail folds the completed
 * steps neatly beneath the answer so readers can verify what AI inspected.
 */

interface StepCopy {
  pending: string;
  running: string;
  done: string;
  skipped?: string | undefined;
  failed: string;
}

const STEP_COPY: Record<TelemetryAiStepId, StepCopy> = {
  [TelemetryAiStepId.ReadException]: {
    pending: translationKey("Read exception and stack trace"),
    running: translationKey("Reading exception and stack trace"),
    done: translationKey("Read exception and stack trace"),
    failed: translationKey("Could not read exception and stack trace"),
  },
  [TelemetryAiStepId.ReadLatestOccurrence]: {
    pending: translationKey("Read latest occurrence"),
    running: translationKey("Reading latest occurrence"),
    done: translationKey("Read latest occurrence"),
    failed: translationKey("Could not read latest occurrence"),
  },
  [TelemetryAiStepId.ReadDeploys]: {
    pending: translationKey("Check recent deploys"),
    running: translationKey("Checking recent deploys"),
    done: translationKey("Checked recent deploys"),
    failed: translationKey("Could not check recent deploys"),
  },
  [TelemetryAiStepId.ReadTrace]: {
    pending: translationKey("Inspect linked trace"),
    running: translationKey("Inspecting linked trace"),
    done: translationKey("Inspected linked trace"),
    skipped: translationKey("No linked trace"),
    failed: translationKey("Could not inspect linked trace"),
  },
  [TelemetryAiStepId.ReadLogs]: {
    pending: translationKey("Read surrounding logs"),
    running: translationKey("Reading surrounding logs"),
    done: translationKey("Read surrounding logs"),
    skipped: translationKey("No surrounding logs"),
    failed: translationKey("Could not read surrounding logs"),
  },
  [TelemetryAiStepId.WriteExplanation]: {
    pending: translationKey("Write explanation and suggested fix"),
    running: translationKey("Writing explanation and suggested fix"),
    done: translationKey("Wrote explanation and suggested fix"),
    failed: translationKey("Could not write explanation"),
  },
  [TelemetryAiStepId.ReadRecentExceptions]: {
    pending: translationKey("Scan recent exceptions"),
    running: translationKey("Scanning recent exceptions"),
    done: translationKey("Scanned recent exceptions"),
    failed: translationKey("Could not scan recent exceptions"),
  },
  [TelemetryAiStepId.CheckDigestCache]: {
    pending: translationKey("Check recent summary"),
    running: translationKey("Checking recent summary"),
    done: translationKey("Checked recent summary"),
    failed: translationKey("Could not check recent summary"),
  },
  [TelemetryAiStepId.WriteDigest]: {
    pending: translationKey("Prioritize and summarize exceptions"),
    running: translationKey("Prioritizing and summarizing exceptions"),
    done: translationKey("Prioritized and summarized exceptions"),
    skipped: translationKey("Nothing new to summarize"),
    failed: translationKey("Could not summarize exceptions"),
  },
  [TelemetryAiStepId.ReadSimilarExceptions]: {
    pending: translationKey("Read similar exceptions"),
    running: translationKey("Reading similar exceptions"),
    done: translationKey("Read similar exceptions"),
    failed: translationKey("Could not read similar exceptions"),
  },
  [TelemetryAiStepId.CheckDuplicateCache]: {
    pending: translationKey("Check recent comparison"),
    running: translationKey("Checking recent comparison"),
    done: translationKey("Checked recent comparison"),
    failed: translationKey("Could not check recent comparison"),
  },
  [TelemetryAiStepId.CompareExceptions]: {
    pending: translationKey("Compare stack traces with OneUptime AI"),
    running: translationKey("Comparing stack traces with OneUptime AI"),
    done: translationKey("Compared stack traces with OneUptime AI"),
    skipped: translationKey("No similar exceptions to compare"),
    failed: translationKey("Could not compare exceptions"),
  },
};

const RECENT_DEPLOY_COUNT: PluralTemplate = {
  one: "{{count}} recent deploy",
  other: "{{count}} recent deploys",
};

const SPAN_COUNT: PluralTemplate = {
  one: "{{count}} span",
  other: "{{count}} spans",
};

const SPAN_COUNT_WITH_ERRORS: PluralTemplate = {
  one: "{{count}} span ({{errors}} with errors)",
  other: "{{count}} spans ({{errors}} with errors)",
};

const LOG_COUNT: PluralTemplate = {
  one: "{{count}} log in trace",
  other: "{{count}} logs in trace",
};

const RECENT_EXCEPTION_COUNT: PluralTemplate = {
  one: "{{count}} exception found",
  other: "{{count}} exceptions found",
};

const SIMILAR_EXCEPTION_COUNT: PluralTemplate = {
  one: "{{count}} similar exception",
  other: "{{count}} similar exceptions",
};

const SHOW_CHECKED_STEPS: PluralTemplate = {
  one: "Show what AI checked ({{count}} step)",
  other: "Show what AI checked ({{count}} steps)",
};

export function getTelemetryAiStepLabel(
  step: TelemetryAiProgressStep,
  translator: Translator,
): string {
  const copy: StepCopy = STEP_COPY[step.id];

  switch (step.status) {
    case TelemetryAiStepStatus.Running:
      return translator.translateText(copy.running) || copy.running;
    case TelemetryAiStepStatus.Done:
      return translator.translateText(copy.done) || copy.done;
    case TelemetryAiStepStatus.Skipped:
      return (
        translator.translateText(copy.skipped || copy.done) ||
        copy.skipped ||
        copy.done
      );
    case TelemetryAiStepStatus.Failed:
      return translator.translateText(copy.failed) || copy.failed;
    case TelemetryAiStepStatus.Pending:
    default:
      return translator.translateText(copy.pending) || copy.pending;
  }
}

export function getTelemetryAiStepDetailText(
  step: TelemetryAiProgressStep,
  translator: Translator,
): string | null {
  const detail: TelemetryAiStepDetail | undefined = step.detail;

  if (!detail) {
    return null;
  }

  if (detail.fromCache) {
    if (step.id === TelemetryAiStepId.CompareExceptions) {
      return translator.translateText("Reused recent comparison") || null;
    }

    return translator.translateText("Reused recent summary") || null;
  }

  switch (step.id) {
    case TelemetryAiStepId.ReadLatestOccurrence: {
      if (detail.serviceName && detail.release) {
        return translator.translateTemplate(
          "{{service}} · release {{release}}",
          {
            service: detail.serviceName,
            release: detail.release,
          },
        );
      }

      if (detail.release) {
        return translator.translateTemplate("Release {{release}}", {
          release: detail.release,
        });
      }

      if (detail.serviceName) {
        return detail.serviceName;
      }

      return null;
    }
    case TelemetryAiStepId.ReadDeploys: {
      if (detail.count === undefined) {
        return null;
      }

      if (detail.count === 0) {
        return translator.translateText("No recent deploys") || null;
      }

      return translator.translatePlural(RECENT_DEPLOY_COUNT, detail.count);
    }
    case TelemetryAiStepId.ReadTrace: {
      if (step.status === TelemetryAiStepStatus.Skipped) {
        return (
          translator.translateText("Latest occurrence has no trace") || null
        );
      }

      if (detail.count === undefined) {
        return null;
      }

      if (detail.count === 0) {
        return translator.translateText("No spans found") || null;
      }

      if (detail.errorSpanCount && detail.errorSpanCount > 0) {
        return translator.translatePlural(
          SPAN_COUNT_WITH_ERRORS,
          detail.count,
          {
            errors: translator.formatNumber(detail.errorSpanCount),
          },
        );
      }

      return translator.translatePlural(SPAN_COUNT, detail.count);
    }
    case TelemetryAiStepId.ReadLogs: {
      if (step.status === TelemetryAiStepStatus.Skipped) {
        return (
          translator.translateText("Latest occurrence has no trace") || null
        );
      }

      if (detail.count === undefined) {
        return null;
      }

      if (detail.count === 0) {
        return translator.translateText("No logs in trace") || null;
      }

      return translator.translatePlural(LOG_COUNT, detail.count);
    }
    case TelemetryAiStepId.ReadRecentExceptions: {
      if (detail.count === undefined) {
        return null;
      }

      if (detail.count === 0) {
        return (
          translator.translateText("No new or regressed exceptions") || null
        );
      }

      return translator.translatePlural(RECENT_EXCEPTION_COUNT, detail.count);
    }
    case TelemetryAiStepId.ReadSimilarExceptions: {
      if (detail.count === undefined || detail.count === 0) {
        return null;
      }

      return translator.translatePlural(SIMILAR_EXCEPTION_COUNT, detail.count);
    }
    default:
      return null;
  }
}

export function formatElapsedClock(totalSeconds: number): string {
  const safeSeconds: number = Math.max(0, Math.floor(totalSeconds));
  const minutes: number = Math.floor(safeSeconds / 60);
  const seconds: number = safeSeconds % 60;

  return `${minutes}:${seconds < 10 ? `0${seconds}` : seconds}`;
}

export function getTelemetryAiProgressPercent(
  steps: ReadonlyArray<TelemetryAiProgressStep>,
): number {
  if (steps.length === 0) {
    return 10;
  }

  let finished: number = 0;
  let running: number = 0;

  for (const step of steps) {
    if (
      step.status === TelemetryAiStepStatus.Done ||
      step.status === TelemetryAiStepStatus.Skipped
    ) {
      finished += 1;
    } else if (step.status === TelemetryAiStepStatus.Running) {
      running += 1;
    }
  }

  // Give partial credit for the active step so the bar reflects real motion.
  const fraction: number = (finished + running * 0.35) / steps.length;

  return Math.max(8, Math.min(96, Math.round(fraction * 100)));
}

function renderStepGlyph(status: TelemetryAiStepStatus): ReactElement {
  switch (status) {
    case TelemetryAiStepStatus.Done:
      return (
        <Icon
          icon={IconProp.CheckCircle}
          className="h-4 w-4 flex-shrink-0 text-emerald-600"
        />
      );
    case TelemetryAiStepStatus.Running:
      return renderInvestigationStatusIndicator("live");
    case TelemetryAiStepStatus.Failed:
      return (
        <Icon
          icon={IconProp.Alert}
          className="h-4 w-4 flex-shrink-0 text-red-600"
        />
      );
    case TelemetryAiStepStatus.Skipped:
      return (
        <Icon
          icon={IconProp.MinusSmall}
          className="h-4 w-4 flex-shrink-0 text-gray-400"
        />
      );
    case TelemetryAiStepStatus.Pending:
    default:
      return (
        <span
          aria-hidden="true"
          className="h-2 w-2 rounded-full border border-gray-300 bg-white"
        />
      );
  }
}

function stepLabelClassName(status: TelemetryAiStepStatus): string {
  switch (status) {
    case TelemetryAiStepStatus.Running:
      return "font-medium text-gray-900";
    case TelemetryAiStepStatus.Done:
      return "text-gray-700";
    case TelemetryAiStepStatus.Failed:
      return "font-medium text-red-700";
    case TelemetryAiStepStatus.Skipped:
    case TelemetryAiStepStatus.Pending:
    default:
      return "text-gray-500";
  }
}

export interface TelemetryAiActivityPanelProps {
  steps: ReadonlyArray<TelemetryAiProgressStep>;
  fallbackTitle: string;
  startedAtMs?: number | undefined;
  onCancel?: (() => void) | undefined;
  isCompact?: boolean | undefined;
  dataTestId?: string | undefined;
}

const TelemetryAiActivityPanel: FunctionComponent<
  TelemetryAiActivityPanelProps
> = (props: TelemetryAiActivityPanelProps): ReactElement => {
  const translator: Translator = useTranslator();
  const [elapsedSeconds, setElapsedSeconds] = useState<number>(0);

  useEffect(() => {
    const origin: number = props.startedAtMs ?? Date.now();

    const update: () => void = (): void => {
      setElapsedSeconds(Math.max(0, Math.floor((Date.now() - origin) / 1000)));
    };

    update();
    const timer: ReturnType<typeof setInterval> = setInterval(update, 1000);

    return () => {
      clearInterval(timer);
    };
  }, [props.startedAtMs]);

  const activeStep: TelemetryAiProgressStep | undefined =
    props.steps.find((step: TelemetryAiProgressStep): boolean => {
      return step.status === TelemetryAiStepStatus.Running;
    }) ||
    [...props.steps]
      .reverse()
      .find((step: TelemetryAiProgressStep): boolean => {
        return step.status === TelemetryAiStepStatus.Done;
      });

  const finishedCount: number = props.steps.filter(
    (step: TelemetryAiProgressStep): boolean => {
      return (
        step.status === TelemetryAiStepStatus.Done ||
        step.status === TelemetryAiStepStatus.Skipped
      );
    },
  ).length;

  const currentStepNumber: number =
    props.steps.length > 0
      ? Math.min(props.steps.length, finishedCount + 1)
      : 1;

  const headline: string = activeStep
    ? getTelemetryAiStepLabel(activeStep, translator)
    : translator.translateText(props.fallbackTitle) || props.fallbackTitle;

  const progressPercent: number = getTelemetryAiProgressPercent(props.steps);

  return (
    <div
      role="status"
      aria-live="polite"
      data-testid={props.dataTestId || "telemetry-ai-activity"}
      className={`rounded-xl border border-gray-200 bg-gray-50/70 ${
        props.isCompact ? "p-3.5" : "p-4"
      }`}
    >
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="flex min-w-0 flex-1 items-center gap-3">
          <div className="flex h-8 w-8 flex-shrink-0 items-center justify-center rounded-lg bg-indigo-50 text-indigo-600 ring-1 ring-inset ring-indigo-600/20">
            <Icon icon={IconProp.Sparkles} className="h-4 w-4" />
          </div>
          <div className="min-w-0 flex-1">
            <div className="flex items-center gap-2">
              {renderInvestigationStatusIndicator("live")}
              <p
                className="truncate text-sm font-semibold text-gray-900"
                data-testid="telemetry-ai-activity-headline"
              >
                {headline}
              </p>
            </div>
            <div className="mt-0.5 flex flex-wrap items-center gap-x-2 gap-y-0.5 text-xs text-gray-500">
              {props.steps.length > 0 ? (
                <span data-testid="telemetry-ai-activity-step-count">
                  {translator.translateTemplate(
                    "Step {{current}} of {{total}}",
                    {
                      current: translator.formatNumber(currentStepNumber),
                      total: translator.formatNumber(props.steps.length),
                    },
                  )}
                </span>
              ) : (
                <></>
              )}
              {props.steps.length > 0 ? (
                <span aria-hidden="true" className="text-gray-400">
                  ·
                </span>
              ) : (
                <></>
              )}
              <span
                className="tabular-nums"
                data-testid="telemetry-ai-activity-elapsed"
              >
                {formatElapsedClock(elapsedSeconds)}
              </span>
            </div>
          </div>
        </div>
        {props.onCancel ? (
          <div className="flex-shrink-0">
            <Button
              title="Cancel"
              buttonStyle={ButtonStyleType.OUTLINE}
              buttonSize={ButtonSize.ExtraSmall}
              dataTestId="telemetry-ai-activity-cancel"
              onClick={props.onCancel}
            />
          </div>
        ) : (
          <></>
        )}
      </div>

      <div
        aria-hidden="true"
        className="mt-3 h-1 w-full overflow-hidden rounded-full bg-gray-200/80"
      >
        <div
          className="h-full rounded-full bg-indigo-600 transition-all duration-500 ease-out"
          style={{ width: `${progressPercent}%` }}
        />
      </div>

      {props.steps.length > 0 ? (
        <ol
          className="mt-3.5 space-y-2 border-t border-gray-200/70 pt-3.5"
          aria-label={translator.translateText("What OneUptime AI is checking")}
          data-testid="telemetry-ai-activity-steps"
        >
          {props.steps.map((step: TelemetryAiProgressStep): ReactElement => {
            const detailText: string | null = getTelemetryAiStepDetailText(
              step,
              translator,
            );

            return (
              <li
                key={step.id}
                data-testid={`telemetry-ai-step-${step.id}`}
                data-step-status={step.status}
                className="flex flex-wrap items-baseline justify-between gap-x-3 gap-y-0.5 text-sm"
              >
                <span className="flex min-w-0 items-center gap-2.5">
                  <span className="flex h-4 w-4 flex-shrink-0 items-center justify-center">
                    {renderStepGlyph(step.status)}
                  </span>
                  <span
                    className={`min-w-0 break-words ${stepLabelClassName(
                      step.status,
                    )}`}
                  >
                    {getTelemetryAiStepLabel(step, translator)}
                  </span>
                </span>
                {detailText ? (
                  <span
                    className="ms-6 text-xs tabular-nums text-gray-500 sm:ms-0 sm:text-end"
                    data-testid={`telemetry-ai-step-detail-${step.id}`}
                  >
                    {detailText}
                  </span>
                ) : (
                  <></>
                )}
              </li>
            );
          })}
        </ol>
      ) : (
        <></>
      )}
    </div>
  );
};

export interface TelemetryAiCheckedTrailProps {
  steps: ReadonlyArray<TelemetryAiProgressStep>;
  dataTestId?: string | undefined;
}

export const TelemetryAiCheckedTrail: FunctionComponent<
  TelemetryAiCheckedTrailProps
> = (props: TelemetryAiCheckedTrailProps): ReactElement => {
  const translator: Translator = useTranslator();
  const [isOpen, setIsOpen] = useState<boolean>(false);

  const recordedSteps: Array<TelemetryAiProgressStep> = props.steps.filter(
    (step: TelemetryAiProgressStep): boolean => {
      return step.status !== TelemetryAiStepStatus.Pending;
    },
  );

  if (recordedSteps.length === 0) {
    return <></>;
  }

  return (
    <div
      className="border-t border-gray-100 pt-3"
      data-testid={props.dataTestId || "telemetry-ai-checked-trail"}
    >
      <button
        type="button"
        aria-expanded={isOpen}
        data-testid="telemetry-ai-checked-toggle"
        onClick={() => {
          setIsOpen(!isOpen);
        }}
        className="inline-flex items-center gap-1.5 rounded text-xs font-medium text-gray-600 transition-colors hover:text-gray-900 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 focus-visible:ring-offset-2"
      >
        <Icon
          icon={isOpen ? IconProp.ChevronUp : IconProp.ChevronDown}
          className="h-3.5 w-3.5 text-gray-500"
        />
        <span>
          {isOpen
            ? translator.translateText("Hide what AI checked")
            : translator.translatePlural(
                SHOW_CHECKED_STEPS,
                recordedSteps.length,
              )}
        </span>
      </button>

      {isOpen ? (
        <ol
          className="mt-2.5 space-y-1.5 rounded-lg border border-gray-200/80 bg-gray-50/60 px-3.5 py-2.5"
          data-testid="telemetry-ai-checked-list"
        >
          {recordedSteps.map((step: TelemetryAiProgressStep): ReactElement => {
            const detailText: string | null = getTelemetryAiStepDetailText(
              step,
              translator,
            );

            return (
              <li
                key={step.id}
                className="flex flex-wrap items-baseline justify-between gap-x-3 gap-y-0.5 text-xs"
              >
                <span className="flex min-w-0 items-center gap-2">
                  <span className="flex h-4 w-4 flex-shrink-0 items-center justify-center">
                    {renderStepGlyph(step.status)}
                  </span>
                  <span
                    className={`min-w-0 break-words ${stepLabelClassName(
                      step.status,
                    )}`}
                  >
                    {getTelemetryAiStepLabel(step, translator)}
                  </span>
                </span>
                {detailText ? (
                  <span className="ms-6 tabular-nums text-gray-500 sm:ms-0 sm:text-end">
                    {detailText}
                  </span>
                ) : (
                  <></>
                )}
              </li>
            );
          })}
        </ol>
      ) : (
        <></>
      )}
    </div>
  );
};

export default TelemetryAiActivityPanel;
