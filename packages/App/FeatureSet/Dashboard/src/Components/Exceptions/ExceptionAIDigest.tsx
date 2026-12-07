import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import OneUptimeDate from "Common/Types/Date";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONObject } from "Common/Types/JSON";
import {
  EXCEPTION_DIGEST_WINDOW_HOURS,
  ExceptionAIDigest as ExceptionAIDigestValue,
  ExceptionDigestItem,
  ExceptionDigestKind,
  ExceptionDigestPriority,
  readExceptionAIDigest,
} from "Common/Types/Telemetry/ExceptionAIDigest";
import {
  createInitialTelemetryAiSteps,
  EXCEPTION_DIGEST_STEP_ORDER,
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
import Pill from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";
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
import {
  isTelemetryAiAbortError,
  postTelemetryAiStream,
} from "../../Utils/TelemetryAiStream";
import useAiOffered from "../../Utils/UseAiOffered";
import InvestigationStatusBadge from "../AI/InvestigationStatusBadge";
import AppLink from "../AppLink/AppLink";
import TelemetryAiActivityPanel, {
  TelemetryAiCheckedTrail,
} from "./TelemetryAiActivityPanel";

/*
 * WHAT IS NEW, ON EXCEPTIONS' INSIGHTS.
 *
 * One click asks OneUptime AI to sum up the exceptions first seen in the
 * last day and the ones that came back after they were resolved: a
 * headline, then each of them in one line, the most urgent first, each a
 * link to the exception (ExceptionDigester). While it runs, the card streams
 * real-time progress events from the server showing what OneUptime AI is
 * scanning and summarizing. With nothing new, it says so and no credit is
 * spent.
 *
 * Not offered while the project's AI is off (useAiOffered). The model's
 * words are shown as plain text: nothing in them can link or load.
 */

export const DIGEST_ROUTE: string = "/telemetry-exception/ai-digest";

const KIND_LABELS: Record<ExceptionDigestKind, string> = {
  [ExceptionDigestKind.New]: translationKey("New"),
  [ExceptionDigestKind.Regressed]: translationKey("Regressed"),
};

const KIND_TONES: Record<ExceptionDigestKind, PillTone> = {
  [ExceptionDigestKind.New]: PillTone.Info,
  [ExceptionDigestKind.Regressed]: PillTone.Warning,
};

const PRIORITY_LABELS: Record<ExceptionDigestPriority, string> = {
  [ExceptionDigestPriority.High]: translationKey("High priority"),
  [ExceptionDigestPriority.Medium]: translationKey("Medium priority"),
  [ExceptionDigestPriority.Low]: translationKey("Low priority"),
};

const PRIORITY_DOTS: Record<ExceptionDigestPriority, string> = {
  [ExceptionDigestPriority.High]: "bg-rose-500",
  [ExceptionDigestPriority.Medium]: "bg-amber-400",
  [ExceptionDigestPriority.Low]: "bg-gray-300",
};

const DIGEST_SIGNALS: ReadonlyArray<{ icon: IconProp; label: string }> = [
  { icon: IconProp.Sparkles, label: translationKey("Newly seen exceptions") },
  { icon: IconProp.Alert, label: translationKey("Regressed exceptions") },
  { icon: IconProp.List, label: translationKey("Prioritized by impact") },
];

interface DigestState {
  digest: ExceptionAIDigestValue | null;
  generatedAt: Date;
}

export function getExceptionRoute(telemetryExceptionId: string): Route {
  return RouteUtil.populateRouteParams(
    RouteMap[PageMap.EXCEPTIONS_VIEW] as Route,
    { modelId: telemetryExceptionId },
  );
}

const ExceptionAIDigest: FunctionComponent = (): ReactElement => {
  const translator: Translator = useTranslator();
  const isAiOffered: boolean = useAiOffered();
  const [state, setState] = useState<DigestState | undefined>(undefined);
  const [isSummarizing, setIsSummarizing] = useState<boolean>(false);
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

  const cancelSummarize: () => void = (): void => {
    abortControllerRef.current?.abort();
    abortControllerRef.current = null;
    setIsSummarizing(false);
    setProgressSteps([]);
  };

  const summarize: () => Promise<void> = async (): Promise<void> => {
    abortControllerRef.current?.abort();
    const controller: AbortController = new AbortController();
    abortControllerRef.current = controller;

    const initialSteps: Array<TelemetryAiProgressStep> =
      upsertTelemetryAiProgressStep(
        createInitialTelemetryAiSteps(EXCEPTION_DIGEST_STEP_ORDER),
        {
          id: TelemetryAiStepId.ReadRecentExceptions,
          status: TelemetryAiStepStatus.Running,
        },
      );
    let latestSteps: Array<TelemetryAiProgressStep> = initialSteps;

    setIsSummarizing(true);
    setStartedAtMs(Date.now());
    setProgressSteps(initialSteps);
    setError(undefined);

    try {
      const data: JSONObject = await postTelemetryAiStream({
        url: URL.fromString(APP_API_URL.toString()).addRoute(DIGEST_ROUTE),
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

      const digest: ExceptionAIDigestValue | null = readExceptionAIDigest(
        data["digest"],
      );

      if (!digest && Number(data["exceptionCount"] || 0) > 0) {
        throw new Error(
          translator.translateText(
            "OneUptime AI did not return a summary. Please try again.",
          ) as string,
        );
      }

      const returnedSteps: Array<TelemetryAiProgressStep> =
        readTelemetryAiProgressSteps(data["steps"]);

      setState({
        digest,
        generatedAt: data["generatedAt"]
          ? new Date(data["generatedAt"] as string)
          : OneUptimeDate.getCurrentDate(),
      });
      setCompletedSteps(
        returnedSteps.length > 0
          ? returnedSteps
          : latestSteps.filter((step: TelemetryAiProgressStep): boolean => {
              return step.status === TelemetryAiStepStatus.Done;
            }),
      );
      setProgressSteps([]);
    } catch (err) {
      if (
        !isMountedRef.current ||
        controller.signal.aborted ||
        isTelemetryAiAbortError(err)
      ) {
        return;
      }

      setProgressSteps([]);
      setError(API.getFriendlyMessage(err));
    } finally {
      if (abortControllerRef.current === controller) {
        abortControllerRef.current = null;
      }

      if (isMountedRef.current) {
        setIsSummarizing(false);
      }
    }
  };

  const summarizeButton: ReactElement = isSummarizing ? (
    <InvestigationStatusBadge
      text="Summarizing…"
      indicator="live"
      ariaLabel="Summary status"
      testId="exception-ai-digest-status"
    />
  ) : (
    <Button
      title={
        state
          ? "Summarize again"
          : "Summarize with OneUptime AI"
      }
      icon={IconProp.Sparkles}
      buttonStyle={state ? ButtonStyleType.NORMAL : ButtonStyleType.PRIMARY}
      buttonSize={ButtonSize.Small}
      dataTestId="exception-ai-digest-summarize"
      onClick={() => {
        void summarize();
      }}
    />
  );

  const renderItem: (item: ExceptionDigestItem) => ReactElement = (
    item: ExceptionDigestItem,
  ): ReactElement => {
    return (
      <li key={item.telemetryExceptionId}>
        <AppLink
          className="group flex items-start gap-3 rounded-lg px-2 py-2.5 hover:bg-gray-50"
          to={getExceptionRoute(item.telemetryExceptionId)}
          dataTestId="exception-ai-digest-item"
        >
          <span
            className={`mt-1.5 h-2 w-2 shrink-0 rounded-full ${PRIORITY_DOTS[item.priority]}`}
            title={translator.translateText(PRIORITY_LABELS[item.priority])}
            aria-label={translator.translateText(
              PRIORITY_LABELS[item.priority],
            )}
          />
          <span className="min-w-0 flex-1">
            <span className="flex flex-wrap items-center gap-1.5">
              <Pill
                text={KIND_LABELS[item.kind]}
                tone={KIND_TONES[item.kind]}
                isDotHidden={true}
              />
              {item.exceptionType ? (
                <span className="truncate font-mono text-xs text-gray-600">
                  {item.exceptionType}
                </span>
              ) : (
                <></>
              )}
            </span>
            <span className="mt-1 block text-sm text-gray-800 group-hover:text-gray-900">
              {item.summary}
            </span>
          </span>
        </AppLink>
      </li>
    );
  };

  return (
    <div className="mb-6" data-testid="exception-ai-digest">
      <Card
        title="What's new"
        description={
          state
            ? translator.translateTemplate(
                "Written by OneUptime AI {{time}}, from the exceptions first seen or back in the last {{hours}} hours.",
                {
                  time: OneUptimeDate.fromNow(new Date(state.generatedAt)),
                  hours: EXCEPTION_DIGEST_WINDOW_HOURS,
                },
              )
            : translator.translateTemplate(
                "OneUptime AI sums up the exceptions first seen in the last {{hours}} hours, and the ones that came back after they were resolved, and says which to look at first.",
                { hours: EXCEPTION_DIGEST_WINDOW_HOURS },
              )
        }
        rightElement={summarizeButton}
      >
        <div className="space-y-3">
          {isSummarizing ? (
            <TelemetryAiActivityPanel
              steps={progressSteps}
              fallbackTitle={translationKey("Summarizing recent exceptions…")}
              startedAtMs={startedAtMs}
              onCancel={cancelSummarize}
              dataTestId="exception-ai-digest-progress"
            />
          ) : !state ? (
            <div className="flex flex-wrap items-center justify-between gap-x-6 gap-y-3 rounded-xl border border-gray-200/80 bg-gray-50/70 px-4 py-3">
              <div className="flex flex-wrap items-center gap-x-5 gap-y-2">
                {DIGEST_SIGNALS.map(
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
                {translator.translateText("Nothing new spends no AI credits.")}
              </p>
            </div>
          ) : (
            <></>
          )}
          {error ? (
            <div
              className="flex items-start gap-2.5 rounded-lg border border-red-200 bg-red-50 px-3.5 py-2.5 text-sm text-red-700"
              role="alert"
              data-testid="exception-ai-digest-error"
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
          )}
          {state && !state.digest ? (
            <p
              className="text-sm text-gray-600"
              data-testid="exception-ai-digest-nothing-new"
            >
              {translator.translateTemplate(
                "No exceptions were first seen or came back in the last {{hours}} hours.",
                { hours: EXCEPTION_DIGEST_WINDOW_HOURS },
              )}
            </p>
          ) : (
            <></>
          )}
          {state && state.digest ? (
            <div
              className={
                isSummarizing
                  ? "space-y-3 opacity-50 transition-opacity"
                  : "space-y-3"
              }
            >
              <p
                className="text-sm font-medium leading-6 text-gray-900"
                data-testid="exception-ai-digest-headline"
              >
                {state.digest.headline}
              </p>
              <ul className="-mx-2 divide-y divide-gray-100">
                {state.digest.items.map(renderItem)}
              </ul>
            </div>
          ) : (
            <></>
          )}
          {!isSummarizing && completedSteps.length > 0 ? (
            <TelemetryAiCheckedTrail steps={completedSteps} />
          ) : (
            <></>
          )}
        </div>
      </Card>
    </div>
  );
};

export default ExceptionAIDigest;
