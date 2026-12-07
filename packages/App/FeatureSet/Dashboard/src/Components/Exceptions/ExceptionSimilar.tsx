import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import {
  DuplicateVerdict,
  DuplicateVerdictKind,
  readDuplicateVerdicts,
  readSimilarExceptions,
  SimilarException,
  SimilarExceptionReason,
} from "Common/Types/Telemetry/SimilarExceptions";
import {
  createInitialTelemetryAiSteps,
  EXCEPTION_DUPLICATE_STEP_ORDER,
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
import ConfirmModal from "Common/UI/Components/Modal/ConfirmModal";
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
import { mergeExceptionInto } from "../../Utils/ExceptionMerge";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import {
  isTelemetryAiAbortError,
  postTelemetryAiStream,
} from "../../Utils/TelemetryAiStream";
import useAiOffered from "../../Utils/UseAiOffered";
import InvestigationStatusBadge from "../AI/InvestigationStatusBadge";
import AppLink from "../AppLink/AppLink";
import TelemetryAiActivityPanel from "./TelemetryAiActivityPanel";

/*
 * OTHER EXCEPTIONS THAT LOOK LIKE THIS ONE, ON ITS OVERVIEW.
 *
 * One root cause can land in several exception groups. This card lists the
 * few that look most like this one - the same message once the values are
 * out, the same function of your code, or most of the same words
 * (SimilarExceptionsReader) - each a link, with its status, and shows only
 * when there are some. Check with OneUptime AI asks which of them are the
 * same bug (ExceptionDuplicateChecker) while streaming live progress steps;
 * not offered while AI is off. The model's words are plain text. One it calls
 * "Likely the same bug", in the same service, can be merged into this
 * exception (TelemetryExceptionMerge) by someone who may edit exceptions,
 * after a confirmation.
 */

export const SIMILAR_ROUTE_PREFIX: string = "/telemetry-exception/similar";
export const SIMILAR_AI_CHECK_ROUTE_PREFIX: string =
  "/telemetry-exception/similar-ai-check";

const REASON_LABELS: Record<SimilarExceptionReason, string> = {
  [SimilarExceptionReason.SameMessage]: translationKey("Same message"),
  [SimilarExceptionReason.SameCodeLocation]:
    translationKey("Same code location"),
  [SimilarExceptionReason.SimilarMessage]: translationKey("Similar message"),
};

const VERDICT_LABELS: Record<DuplicateVerdictKind, string> = {
  [DuplicateVerdictKind.Duplicate]: translationKey("Likely the same bug"),
  [DuplicateVerdictKind.Related]: translationKey("A related bug"),
  [DuplicateVerdictKind.Different]: translationKey("A different bug"),
};

const VERDICT_TONES: Record<DuplicateVerdictKind, PillTone> = {
  [DuplicateVerdictKind.Duplicate]: PillTone.Danger,
  [DuplicateVerdictKind.Related]: PillTone.Warning,
  [DuplicateVerdictKind.Different]: PillTone.Neutral,
};

export interface ComponentProps {
  telemetryExceptionId: ObjectID;
  /*
   * Whether a duplicate may be merged into this exception: the reader may
   * edit exceptions, and this one was not merged into another itself.
   */
  canMerge?: boolean | undefined;
  // Called once one was merged in, so the page reads itself again.
  onMerged?: (() => void) | undefined;
}

function exceptionRoute(telemetryExceptionId: string): Route {
  return RouteUtil.populateRouteParams(
    RouteMap[PageMap.EXCEPTIONS_VIEW] as Route,
    { modelId: telemetryExceptionId },
  );
}

const ExceptionSimilar: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const isAiOffered: boolean = useAiOffered();
  const exceptionId: string = props.telemetryExceptionId.toString();
  const [similar, setSimilar] = useState<Array<SimilarException>>([]);
  const [verdicts, setVerdicts] = useState<Array<DuplicateVerdict> | null>(
    null,
  );
  const [isChecking, setIsChecking] = useState<boolean>(false);
  const [startedAtMs, setStartedAtMs] = useState<number | undefined>(undefined);
  const [progressSteps, setProgressSteps] = useState<
    Array<TelemetryAiProgressStep>
  >([]);
  const [error, setError] = useState<string | undefined>(undefined);
  // The duplicate a merge is being confirmed for.
  const [mergeCandidate, setMergeCandidate] = useState<
    SimilarException | undefined
  >(undefined);
  const [isMerging, setIsMerging] = useState<boolean>(false);
  const [mergeError, setMergeError] = useState<string | undefined>(undefined);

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

  useEffect(() => {
    let isCurrent: boolean = true;

    abortControllerRef.current?.abort();
    abortControllerRef.current = null;
    setSimilar([]);
    setVerdicts(null);
    setIsChecking(false);
    setProgressSteps([]);
    setError(undefined);

    const load: () => Promise<void> = async (): Promise<void> => {
      try {
        const response: HTTPErrorResponse | HTTPResponse<JSONObject> =
          await API.post({
            url: URL.fromString(APP_API_URL.toString()).addRoute(
              `${SIMILAR_ROUTE_PREFIX}/${exceptionId}`,
            ),
            data: {},
            headers: ModelAPI.getCommonHeaders(),
          });

        if (response instanceof HTTPErrorResponse) {
          throw response;
        }

        if (isCurrent) {
          setSimilar(
            readSimilarExceptions((response.data as JSONObject)["similar"]),
          );
        }
      } catch {
        // Quiet: without similar exceptions the card is simply not shown.
        if (isCurrent) {
          setSimilar([]);
        }
      }
    };

    void load();

    return () => {
      isCurrent = false;
    };
  }, [exceptionId]);

  if (similar.length === 0) {
    return <></>;
  }

  const cancelCheck: () => void = (): void => {
    abortControllerRef.current?.abort();
    abortControllerRef.current = null;
    setIsChecking(false);
    setProgressSteps([]);
  };

  const check: () => Promise<void> = async (): Promise<void> => {
    abortControllerRef.current?.abort();
    const controller: AbortController = new AbortController();
    abortControllerRef.current = controller;

    const initialSteps: Array<TelemetryAiProgressStep> =
      upsertTelemetryAiProgressStep(
        createInitialTelemetryAiSteps(EXCEPTION_DUPLICATE_STEP_ORDER),
        {
          id: TelemetryAiStepId.ReadSimilarExceptions,
          status: TelemetryAiStepStatus.Running,
        },
      );
    let latestSteps: Array<TelemetryAiProgressStep> = initialSteps;

    setIsChecking(true);
    setStartedAtMs(Date.now());
    setProgressSteps(initialSteps);
    setError(undefined);

    try {
      const data: JSONObject = await postTelemetryAiStream({
        url: URL.fromString(APP_API_URL.toString()).addRoute(
          `${SIMILAR_AI_CHECK_ROUTE_PREFIX}/${exceptionId}`,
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

      const nextSimilar: Array<SimilarException> = readSimilarExceptions(
        data["similar"],
      );

      if (nextSimilar.length > 0) {
        setSimilar(nextSimilar);
      }

      setVerdicts(readDuplicateVerdicts(data["verdicts"]));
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
        setIsChecking(false);
      }
    }
  };

  const merge: (candidate: SimilarException) => Promise<void> = async (
    candidate: SimilarException,
  ): Promise<void> => {
    setIsMerging(true);
    setMergeError(undefined);

    try {
      await mergeExceptionInto({
        survivorId: exceptionId,
        mergedId: candidate.telemetryExceptionId,
      });

      setSimilar(
        similar.filter((entry: SimilarException): boolean => {
          return entry.telemetryExceptionId !== candidate.telemetryExceptionId;
        }),
      );
      setMergeCandidate(undefined);
      props.onMerged?.();
    } catch (err) {
      setMergeError(API.getFriendlyMessage(err));
    }

    setIsMerging(false);
  };

  const verdictFor: (id: string) => DuplicateVerdict | undefined = (
    id: string,
  ): DuplicateVerdict | undefined => {
    return (verdicts || []).find((verdict: DuplicateVerdict): boolean => {
      return verdict.telemetryExceptionId === id;
    });
  };

  const checkButton: ReactElement = isAiOffered ? (
    isChecking ? (
      <InvestigationStatusBadge
        text="Checking…"
        indicator="live"
        ariaLabel="Duplicate check status"
        testId="exception-similar-ai-status"
      />
    ) : (
      <Button
        title={
          verdicts
            ? translationKey("Check again")
            : translationKey("Check with OneUptime AI")
        }
        icon={IconProp.Sparkles}
        buttonStyle={ButtonStyleType.NORMAL}
        buttonSize={ButtonSize.Small}
        dataTestId="exception-similar-ai-check"
        onClick={() => {
          void check();
        }}
      />
    )
  ) : (
    <></>
  );

  return (
    <Card
      title="Similar exceptions"
      description="Other exceptions that look like this one: the same message once the values are taken out, the same function of your code, or most of the same words."
      rightElement={checkButton}
    >
      <div className="space-y-3" data-testid="exception-similar">
        {isChecking ? (
          <TelemetryAiActivityPanel
            steps={progressSteps}
            fallbackTitle={translationKey("Checking similar exceptions…")}
            startedAtMs={startedAtMs}
            onCancel={cancelCheck}
            isCompact={true}
            dataTestId="exception-similar-ai-progress"
          />
        ) : (
          <></>
        )}
        {error ? (
          <div
            className="flex items-start gap-2.5 rounded-lg border border-red-200 bg-red-50 px-3.5 py-2.5 text-sm text-red-700"
            role="alert"
            data-testid="exception-similar-error"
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
        <ul className="-mx-2 divide-y divide-gray-100">
          {similar.map((entry: SimilarException): ReactElement => {
            const verdict: DuplicateVerdict | undefined = verdictFor(
              entry.telemetryExceptionId,
            );
            const isMergeable: boolean =
              Boolean(props.canMerge) &&
              entry.isSameService === true &&
              verdict?.verdict === DuplicateVerdictKind.Duplicate;

            return (
              <li
                key={entry.telemetryExceptionId}
                className="flex items-center gap-2"
              >
                <AppLink
                  className="group block min-w-0 flex-1 rounded-lg px-2 py-2 hover:bg-gray-50"
                  to={exceptionRoute(entry.telemetryExceptionId)}
                  dataTestId="exception-similar-item"
                >
                  <span className="flex flex-wrap items-center gap-1.5">
                    {entry.exceptionType ? (
                      <span className="truncate font-mono text-xs text-gray-700">
                        {entry.exceptionType}
                      </span>
                    ) : (
                      <></>
                    )}
                    <Pill
                      text={REASON_LABELS[entry.reason]}
                      tone={PillTone.Info}
                      isDotHidden={true}
                    />
                    {entry.isArchived || entry.isResolved ? (
                      <Pill
                        text={entry.isArchived ? "Archived" : "Resolved"}
                        tone={
                          entry.isArchived ? PillTone.Paused : PillTone.Success
                        }
                      />
                    ) : (
                      <></>
                    )}
                    {verdict ? (
                      <Pill
                        dataTestId="exception-similar-verdict"
                        text={VERDICT_LABELS[verdict.verdict]}
                        tone={VERDICT_TONES[verdict.verdict]}
                        isDotHidden={true}
                      />
                    ) : (
                      <></>
                    )}
                    <span className="ms-auto text-xs tabular-nums text-gray-500">
                      {translator.translatePlural(
                        {
                          one: "{{count}} occurrence",
                          other: "{{count}} occurrences",
                        },
                        entry.occurrenceCount,
                      )}
                    </span>
                  </span>
                  <span className="mt-0.5 block truncate text-sm text-gray-800">
                    {entry.message || entry.exceptionType}
                  </span>
                  {verdict && verdict.reason ? (
                    <span
                      className="mt-0.5 block text-xs text-gray-500"
                      data-testid="exception-similar-verdict-reason"
                    >
                      {verdict.reason}
                    </span>
                  ) : (
                    <></>
                  )}
                </AppLink>
                {isMergeable ? (
                  <div className="flex-shrink-0 pe-2">
                    <Button
                      title="Merge"
                      icon={IconProp.Link}
                      buttonStyle={ButtonStyleType.NORMAL}
                      buttonSize={ButtonSize.Small}
                      dataTestId="exception-similar-merge"
                      onClick={() => {
                        setMergeError(undefined);
                        setMergeCandidate(entry);
                      }}
                    />
                  </div>
                ) : (
                  <></>
                )}
              </li>
            );
          })}
        </ul>
      </div>
      {mergeCandidate ? (
        <ConfirmModal
          title="Merge into this exception?"
          description={translator.translateTemplate(
            "{{name}} becomes part of this exception: all its occurrences, past and new, count here, and it leaves the list. You can unmerge it from its page.",
            {
              name: mergeCandidate.message
                ? `${mergeCandidate.exceptionType}: ${mergeCandidate.message}`
                : mergeCandidate.exceptionType,
            },
          )}
          submitButtonText="Merge"
          isLoading={isMerging}
          error={mergeError}
          onClose={() => {
            setMergeCandidate(undefined);
          }}
          onSubmit={() => {
            void merge(mergeCandidate);
          }}
        />
      ) : (
        <></>
      )}
    </Card>
  );
};

export default ExceptionSimilar;
