import PageComponentProps from "../PageComponentProps";
import {
  CLOSED_LOOP_COPY,
  CLOSED_LOOP_LANE_LABELS_COPY,
  CLOSED_LOOP_LEVEL_LABELS,
} from "../../Components/AI/ClosedLoop/ClosedLoopOverviewCopy";
import ClosedLoopOverviewView, {
  ClosedLoopOverviewRoutes,
} from "../../Components/AI/ClosedLoop/ClosedLoopOverviewView";
import ProjectAiNotice from "../../Components/AISettings/ProjectAiNotice";
import { ProjectAiNoticeContext } from "../../Components/AISettings/ProjectAiSettingsCopy";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import { AutonomyTrustLevel } from "Common/Types/AI/AutonomyTrustLevel";
import {
  CLOSED_LOOP_OVERVIEW_AUTONOMY_PATH,
  CLOSED_LOOP_OVERVIEW_SUMMARY_PATH,
  ClosedLoopAutonomyAdjustmentResponse,
  ClosedLoopAutonomyLaneSummary,
  ClosedLoopOverviewData,
  ClosedLoopPendingApprovalItem,
  parseClosedLoopAutonomyAdjustmentResponse,
  parseClosedLoopOverviewData,
} from "Common/Types/AI/ClosedLoopOverview";
import CodeFixTaskType from "Common/Types/AI/CodeFixTaskType";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import { UnifiedApprovalDecisionAction } from "Common/Types/Approval/UnifiedApproval";
import { JSONObject } from "Common/Types/JSON";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import CardListSkeleton from "Common/UI/Components/Skeleton/CardListSkeleton";
import StatTilesSkeleton from "Common/UI/Components/Skeleton/StatTilesSkeleton";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import Toast from "Common/UI/Utils/Toast";
import {
  Translator,
  translatableTerm,
  translateTemplate,
} from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  Fragment,
  FunctionComponent,
  MutableRefObject,
  ReactElement,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";

export type ComponentProps = PageComponentProps;

const UNIFIED_APPROVAL_DECIDE_ROUTE: string = "/unified-approval/decide";

const ClosedLoopOverview: FunctionComponent<ComponentProps> = (
  _props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [data, setData] = useState<ClosedLoopOverviewData | null>(null);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [loadError, setLoadError] = useState<string>("");
  const [actionError, setActionError] = useState<string | null>(null);
  const [updatingLaneTaskType, setUpdatingLaneTaskType] =
    useState<CodeFixTaskType | null>(null);
  const [decidingApprovalId, setDecidingApprovalId] = useState<string | null>(
    null,
  );
  const [refreshTick, setRefreshTick] = useState<number>(0);

  const requestRef: MutableRefObject<number> = useRef<number>(0);

  const routes: ClosedLoopOverviewRoutes = useMemo(() => {
    return {
      insights: RouteUtil.populateRouteParams(
        RouteMap[PageMap.AI_INSIGHTS] as Route,
      ),
      codeTasks: RouteUtil.populateRouteParams(RouteMap[PageMap.CODE] as Route),
      aiResults: RouteUtil.populateRouteParams(
        RouteMap[PageMap.SETTINGS_AI_RESULTS] as Route,
      ),
      repositories: RouteUtil.populateRouteParams(
        RouteMap[PageMap.CODE_REPOSITORIES] as Route,
      ),
      insightsSettings: RouteUtil.populateRouteParams(
        RouteMap[PageMap.AI_INSIGHTS_SETTINGS] as Route,
      ),
      projectAiSettings: RouteUtil.populateRouteParams(
        RouteMap[PageMap.SETTINGS_AI_FEATURES] as Route,
      ),
      slos: RouteUtil.populateRouteParams(RouteMap[PageMap.SLOS] as Route),
    };
  }, []);

  const fetchOverview: () => Promise<void> =
    useCallback(async (): Promise<void> => {
      const requestId: number = ++requestRef.current;
      setIsLoading(true);
      setLoadError("");

      let parsed: ClosedLoopOverviewData | null = null;
      let failure: string = "";

      try {
        const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
          await API.post<JSONObject>({
            url: URL.fromString(APP_API_URL.toString()).addRoute(
              CLOSED_LOOP_OVERVIEW_SUMMARY_PATH,
            ),
            data: {},
            headers: ModelAPI.getCommonHeaders(),
          });

        if (response instanceof HTTPErrorResponse) {
          throw response;
        }

        parsed = parseClosedLoopOverviewData(response.data);

        if (!parsed) {
          throw new Error(
            translateTemplate(CLOSED_LOOP_COPY.unreadableResponse),
          );
        }
      } catch (err) {
        parsed = null;
        failure = API.getFriendlyMessage(err);
      }

      if (requestId !== requestRef.current) {
        return;
      }

      setData(parsed);
      setLoadError(failure);
      setIsLoading(false);
    }, []);

  useEffect(() => {
    fetchOverview().catch(() => {
      // handled inside fetchOverview
    });
  }, [fetchOverview, refreshTick]);

  const handleAdjustAutonomy: (
    lane: ClosedLoopAutonomyLaneSummary,
    targetLevel: AutonomyTrustLevel,
  ) => void = useCallback(
    (
      lane: ClosedLoopAutonomyLaneSummary,
      targetLevel: AutonomyTrustLevel,
    ): void => {
      setUpdatingLaneTaskType(lane.taskType);
      setActionError(null);

      API.post<JSONObject>({
        url: URL.fromString(APP_API_URL.toString()).addRoute(
          CLOSED_LOOP_OVERVIEW_AUTONOMY_PATH,
        ),
        data: {
          taskType: lane.taskType,
          targetLevel,
        },
        headers: ModelAPI.getCommonHeaders(),
      })
        .then((response: HTTPResponse<JSONObject> | HTTPErrorResponse) => {
          if (response instanceof HTTPErrorResponse) {
            throw response;
          }

          const updated: ClosedLoopAutonomyAdjustmentResponse | null =
            parseClosedLoopAutonomyAdjustmentResponse(response.data);

          if (!updated) {
            throw new Error(
              translateTemplate(CLOSED_LOOP_COPY.unreadableResponse),
            );
          }

          setData(
            (
              current: ClosedLoopOverviewData | null,
            ): ClosedLoopOverviewData | null => {
              if (!current) {
                return current;
              }

              return {
                ...current,
                autonomyLanes: current.autonomyLanes.map(
                  (
                    existing: ClosedLoopAutonomyLaneSummary,
                  ): ClosedLoopAutonomyLaneSummary => {
                    return existing.taskType === updated.lane.taskType
                      ? updated.lane
                      : existing;
                  },
                ),
                advancedSettings: {
                  ...current.advancedSettings,
                  projectAutoMergeOptIn: updated.projectAutoMergeOptIn,
                  optedInTaskTypes: updated.optedInTaskTypes,
                },
              };
            },
          );

          const laneNameKey: string =
            CLOSED_LOOP_LANE_LABELS_COPY[updated.lane.taskType] ||
            updated.lane.label;
          Toast.success(
            translator.translateTemplate(
              CLOSED_LOOP_COPY.autonomyUpdatedToastTemplate,
              {
                lane: translatableTerm(laneNameKey),
                level: translatableTerm(
                  CLOSED_LOOP_LEVEL_LABELS[updated.lane.activeLevel],
                ),
              },
            ),
          );
        })
        .catch((err: unknown) => {
          setActionError(API.getFriendlyMessage(err));
        })
        .finally(() => {
          setUpdatingLaneTaskType(null);
        });
    },
    [translator],
  );

  const handleDecideApproval: (
    item: ClosedLoopPendingApprovalItem,
    action: UnifiedApprovalDecisionAction,
  ) => void = useCallback(
    (
      item: ClosedLoopPendingApprovalItem,
      action: UnifiedApprovalDecisionAction,
    ): void => {
      setDecidingApprovalId(item.id);
      setActionError(null);

      API.post<JSONObject>({
        url: URL.fromString(APP_API_URL.toString()).addRoute(
          UNIFIED_APPROVAL_DECIDE_ROUTE,
        ),
        data: {
          engine: item.engine,
          sourceRecordId: item.sourceRecordId,
          action,
          ...(item.planFingerprint
            ? { planFingerprint: item.planFingerprint }
            : {}),
          ...(item.expectedApprovalStep
            ? { expectedApprovalStep: item.expectedApprovalStep }
            : {}),
        },
        headers: ModelAPI.getCommonHeaders(),
      })
        .then((response: HTTPResponse<JSONObject> | HTTPErrorResponse) => {
          if (response instanceof HTTPErrorResponse) {
            throw response;
          }

          const toastCopy: string =
            action === UnifiedApprovalDecisionAction.Approve
              ? CLOSED_LOOP_COPY.approvalApprovedToast
              : CLOSED_LOOP_COPY.approvalDismissedToast;
          Toast.success(translator.translateText(toastCopy) || toastCopy);
          setRefreshTick((tick: number): number => {
            return tick + 1;
          });
        })
        .catch((err: unknown) => {
          setActionError(API.getFriendlyMessage(err));
        })
        .finally(() => {
          setDecidingApprovalId(null);
        });
    },
    [translator],
  );

  let body: ReactElement;

  if (isLoading) {
    body = (
      <div className="space-y-5" data-testid="closed-loop-loading">
        <StatTilesSkeleton count={4} />
        <CardListSkeleton count={3} lines={2} />
      </div>
    );
  } else if (!data) {
    body = (
      <div data-testid="closed-loop-error">
        <ErrorMessage
          message={loadError || CLOSED_LOOP_COPY.loadError}
          whatFailed={translator.translateText(CLOSED_LOOP_COPY.whatFailedLoad)}
          onRefreshClick={() => {
            setRefreshTick((tick: number): number => {
              return tick + 1;
            });
          }}
        />
      </div>
    );
  } else {
    body = (
      <ClosedLoopOverviewView
        data={data}
        routes={routes}
        updatingLaneTaskType={updatingLaneTaskType}
        decidingApprovalId={decidingApprovalId}
        actionError={actionError}
        onDismissActionError={() => {
          setActionError(null);
        }}
        onAdjustAutonomy={handleAdjustAutonomy}
        onDecideApproval={handleDecideApproval}
      />
    );
  }

  return (
    <Fragment>
      <ProjectAiNotice context={ProjectAiNoticeContext.Insights} />
      {body}
    </Fragment>
  );
};

export default ClosedLoopOverview;
