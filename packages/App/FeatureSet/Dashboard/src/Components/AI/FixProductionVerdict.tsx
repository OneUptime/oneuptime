import CodeRepository from "Common/Models/DatabaseModels/CodeRepository";
import FixProductionStatus from "Common/Types/AI/FixProductionStatus";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONObject } from "Common/Types/JSON";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import { ErrorInSentence } from "Common/UI/Components/ErrorMessage/ErrorSentence";
import Icon from "Common/UI/Components/Icon/Icon";
import Link from "Common/UI/Components/Link/Link";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import Navigation from "Common/UI/Utils/Navigation";
import PermissionGate, {
  ModelAction,
  PermissionGateResult,
} from "Common/UI/Utils/PermissionGate";
import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useMemo,
  useState,
} from "react";
import {
  AI_TASK_TONE_CLASS_NAMES,
  AITaskTone,
} from "../../Utils/ExceptionAIAssistance";
import {
  FixProductionWords,
  RegressedFixActionsState,
  getFixProductionLabel,
  getFixProductionVerdictTone,
  getRegressedFixActionsState,
} from "../../Utils/FixProduction";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";

/*
 * Merged is not fixed: what production showed once a merged AI fix
 * shipped (FixProductionVerifier), wherever the fix is shown - a block with
 * the verdict and the sentence that backs it, or, where a row has room for
 * a word only, a pill whose sentence shows on hover. Told by its tone too:
 * green fixed, red not, gray impossible to tell, blue still on its way.
 *
 * When an AI fix regresses in production, full cards also offer one-click
 * follow-up actions (Issue #13180): Open Revert PR and Try Round-2 Fix.
 */

const REGRESSED_FIX_ACTIONS_NOT_ALLOWED_SENTENCE: string = translationKey(
  "Ask a Project Admin for permission to edit code repositories to run this action.",
);

export interface FixProductionVerdictData extends FixProductionWords {
  summary?: string | undefined;
  pullRequestId?: string | undefined;
  canRevert?: boolean | undefined;
  revertPullRequestUrl?: string | undefined;
  revertAiRunId?: string | undefined;
  round2AiRunId?: string | undefined;
}

export interface ComponentProps {
  production: FixProductionVerdictData;
  // A pill, for a row that has room for one word.
  isCompact?: boolean | undefined;
  testId?: string | undefined;
  className?: string | undefined;
  onActionCompleted?: (() => void) | undefined;
}

const FixProductionVerdict: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const tone: AITaskTone = getFixProductionVerdictTone(props.production);
  const words: string = getFixProductionLabel(props.production);
  const label: string = translator.translateText(words) || words;

  const pullRequestId: string | undefined = props.production.pullRequestId;
  const [isOpeningRevert, setIsOpeningRevert] = useState<boolean>(false);
  const [isStartingRound2, setIsStartingRound2] = useState<boolean>(false);
  const [actionError, setActionError] = useState<string | undefined>(undefined);
  const [revertPullRequestUrl, setRevertPullRequestUrl] = useState<
    string | undefined
  >(props.production.revertPullRequestUrl);
  const [revertAiRunId, setRevertAiRunId] = useState<string | undefined>(
    props.production.revertAiRunId,
  );
  const [round2AiRunId, setRound2AiRunId] = useState<string | undefined>(
    props.production.round2AiRunId,
  );

  useEffect(() => {
    setRevertPullRequestUrl(props.production.revertPullRequestUrl);
    setRevertAiRunId(props.production.revertAiRunId);
    setRound2AiRunId(props.production.round2AiRunId);
    setActionError(undefined);
  }, [
    pullRequestId,
    props.production.revertPullRequestUrl,
    props.production.revertAiRunId,
    props.production.round2AiRunId,
  ]);

  const actionGate: PermissionGateResult = useMemo((): PermissionGateResult => {
    return PermissionGate.checkPermissions(
      PermissionGate.getModelPermissions(
        new CodeRepository(),
        ModelAction.Update,
      ),
      { sentence: REGRESSED_FIX_ACTIONS_NOT_ALLOWED_SENTENCE },
    );
  }, []);

  const disabledReason: string | undefined = actionGate.isAllowed
    ? undefined
    : actionGate.disabledReason ||
      translator.translateText(REGRESSED_FIX_ACTIONS_NOT_ALLOWED_SENTENCE);

  const actionsState: RegressedFixActionsState = getRegressedFixActionsState({
    status: props.production.status,
    pullRequestId,
    canRevert: props.production.canRevert,
    revertPullRequestUrl,
    revertAiRunId,
    isCompact: props.isCompact,
  });

  const navigateToTask: (taskId: string) => void = (taskId: string): void => {
    Navigation.navigate(
      RouteUtil.populateRouteParams(RouteMap[PageMap.CODE_TASK_VIEW] as Route, {
        modelId: taskId,
      }),
    );
  };

  const handleOpenRevert: () => Promise<void> = async (): Promise<void> => {
    if (!pullRequestId || isOpeningRevert) {
      return;
    }

    setIsOpeningRevert(true);
    setActionError(undefined);

    try {
      const response: HTTPErrorResponse | HTTPResponse<JSONObject> =
        await API.post<JSONObject>({
          url: URL.fromString(APP_API_URL.toString()).addRoute(
            "/ai-agent-task-pull-request/revert-pull-request",
          ),
          data: { pullRequestId },
          headers: ModelAPI.getCommonHeaders(),
        });

      if (response instanceof HTTPErrorResponse) {
        throw response;
      }

      const prUrl: string | undefined =
        typeof response.data?.["pullRequestUrl"] === "string" &&
        response.data["pullRequestUrl"]
          ? (response.data["pullRequestUrl"] as string)
          : undefined;
      const runId: string | undefined =
        typeof response.data?.["runId"] === "string" && response.data["runId"]
          ? (response.data["runId"] as string)
          : undefined;

      if (prUrl) {
        setRevertPullRequestUrl(prUrl);
      } else if (runId) {
        setRevertAiRunId(runId);
      }

      if (props.onActionCompleted) {
        props.onActionCompleted();
      }
    } catch (err) {
      setActionError(API.getFriendlyMessage(err));
    } finally {
      setIsOpeningRevert(false);
    }
  };

  const handleStartRound2: () => Promise<void> = async (): Promise<void> => {
    if (!pullRequestId || isStartingRound2) {
      return;
    }

    setIsStartingRound2(true);
    setActionError(undefined);

    try {
      const response: HTTPErrorResponse | HTTPResponse<JSONObject> =
        await API.post<JSONObject>({
          url: URL.fromString(APP_API_URL.toString()).addRoute(
            "/ai-agent-task-pull-request/retry-regressed-fix",
          ),
          data: { pullRequestId },
          headers: ModelAPI.getCommonHeaders(),
        });

      if (response instanceof HTTPErrorResponse) {
        throw response;
      }

      const runId: string | undefined =
        typeof response.data?.["runId"] === "string" && response.data["runId"]
          ? (response.data["runId"] as string)
          : undefined;

      if (runId) {
        setRound2AiRunId(runId);
      }

      if (props.onActionCompleted) {
        props.onActionCompleted();
      }
    } catch (err) {
      setActionError(API.getFriendlyMessage(err));
    } finally {
      setIsStartingRound2(false);
    }
  };

  if (props.isCompact) {
    return (
      <span
        data-testid={props.testId || "fix-production-verdict"}
        data-production-status={props.production.status}
        title={props.production.summary || undefined}
        className={`inline-flex items-center whitespace-nowrap rounded-full px-2 py-0.5 text-xs font-medium ring-1 ring-inset ${
          AI_TASK_TONE_CLASS_NAMES[tone]
        } ${props.className || ""}`}
      >
        {label}
      </span>
    );
  }

  return (
    <div
      data-testid={props.testId || "fix-production-verdict"}
      data-production-status={props.production.status}
      className={`max-w-3xl rounded-lg px-3 py-2 text-sm ring-1 ring-inset ${
        AI_TASK_TONE_CLASS_NAMES[tone]
      } ${props.className || ""}`}
    >
      <p className="font-medium">{label}</p>
      {props.production.summary ? (
        <p className="mt-1 break-words">{props.production.summary}</p>
      ) : (
        <></>
      )}
      {actionsState.showActions &&
      props.production.status === FixProductionStatus.Regressed ? (
        <div
          className="mt-2.5 flex flex-wrap items-center gap-2"
          data-testid="fix-production-regressed-actions"
        >
          {actionsState.showRound2Action ? (
            round2AiRunId ? (
              <Button
                title="View Round-2 Fix"
                icon={IconProp.ExternalLink}
                buttonStyle={ButtonStyleType.OUTLINE}
                buttonSize={ButtonSize.Small}
                dataTestId="fix-production-view-round2"
                onClick={() => {
                  navigateToTask(round2AiRunId);
                }}
              />
            ) : (
              <Button
                title="Try Round-2 Fix"
                icon={IconProp.Sparkles}
                buttonStyle={ButtonStyleType.NORMAL}
                buttonSize={ButtonSize.Small}
                dataTestId="fix-production-retry-round2"
                isLoading={isStartingRound2}
                disabled={Boolean(disabledReason) || isOpeningRevert}
                tooltip={disabledReason}
                onClick={() => {
                  void handleStartRound2();
                }}
              />
            )
          ) : (
            <></>
          )}
          {actionsState.showRevertAction ? (
            revertPullRequestUrl ? (
              <Link
                to={URL.fromString(revertPullRequestUrl)}
                openInNewTab={true}
                dataTestId="fix-production-view-revert-pr"
                className="inline-flex items-center gap-1 rounded-md bg-white px-2.5 py-1 text-xs font-medium text-indigo-700 ring-1 ring-inset ring-gray-300 hover:bg-gray-50"
              >
                <>
                  {translator.translateText("View Revert PR")}
                  <Icon
                    icon={IconProp.ExternalLink}
                    className="h-3.5 w-3.5 flex-shrink-0"
                  />
                </>
              </Link>
            ) : revertAiRunId ? (
              <Button
                title="View Revert Task"
                icon={IconProp.ExternalLink}
                buttonStyle={ButtonStyleType.OUTLINE}
                buttonSize={ButtonSize.Small}
                dataTestId="fix-production-view-revert-task"
                onClick={() => {
                  navigateToTask(revertAiRunId);
                }}
              />
            ) : (
              <Button
                title="Open Revert PR"
                icon={IconProp.ArrowUturnLeft}
                buttonStyle={ButtonStyleType.OUTLINE}
                buttonSize={ButtonSize.Small}
                dataTestId="fix-production-open-revert"
                isLoading={isOpeningRevert}
                disabled={Boolean(disabledReason) || isStartingRound2}
                tooltip={disabledReason}
                onClick={() => {
                  void handleOpenRevert();
                }}
              />
            )
          ) : (
            <></>
          )}
        </div>
      ) : (
        <></>
      )}
      {actionError ? (
        <p
          role="alert"
          data-testid="fix-production-action-error"
          className="mt-2 text-xs font-medium text-red-700"
        >
          <ErrorInSentence message={actionError} showWhereToLook={true} />
        </p>
      ) : (
        <></>
      )}
    </div>
  );
};

export default FixProductionVerdict;
