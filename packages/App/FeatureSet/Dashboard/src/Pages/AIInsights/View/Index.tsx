import PageComponentProps from "../../PageComponentProps";
import InsightFixTask from "../../../Components/AIInsights/InsightFixTask";
import useInsightFixTasks, {
  InsightFixTasks,
} from "../../../Components/AIInsights/UseInsightFixTasks";
import { INSIGHT_FIX_TASK_DESCRIPTION } from "../../../Components/Code/CodeTaskStatusCopy";
import { CodeTaskSummaryJSON } from "Common/Types/AI/CodeTask";
import {
  getHumanVerdictElement,
  getInsightTypeElement,
  getInsightTypeIcon,
  getSeverityElement,
  getSeverityTileClasses,
  getStatusElement,
  getStatusLabel,
  getTriageVerdictElement,
} from "../../../Components/AIInsights/InsightPresentation";
import {
  getInsightClosedReason,
  getInsightNotedReason,
  InsightNotedReason,
  InsightReason,
} from "../../../Components/AIInsights/InsightNotedReason";
import InsightReasonSentence from "../../../Components/AIInsights/InsightReasonSentence";
import RelatedInsights from "../../../Components/AIInsights/RelatedInsights";
import InsightFactsList, {
  InsightFact,
} from "../../../Components/AIInsights/InsightFactsList";
import InsightPanel from "../../../Components/AIInsights/InsightPanel";
import InsightTriageReport from "../../../Components/AIInsights/InsightTriageReport";
import InsightActionError, {
  InsightActionRefusal,
  readInsightActionRefusal,
} from "../../../Components/AIInsights/InsightActionError";
import InsightTitleText from "../../../Components/AIInsights/InsightTitleText";
import FixProductionVerdict from "../../../Components/AI/FixProductionVerdict";
import ProfileFixStrip from "../../../Components/Profiles/ProfileFixStrip";
import {
  doesInsightOfferProfileFix,
  getProfileInsightFixRequest,
  getProfileInsightMonitorRoute,
} from "../../../Components/TelemetryAi/ProfileInsightFixRequest";
import TelemetryAiFixStrip from "../../../Components/TelemetryAi/TelemetryAiFixStrip";
import { doesInsightOfferTelemetryAiFix } from "../../../Components/TelemetryAi/TelemetryAiFixCopy";
import SpanMetricsStepPanel from "../../../Components/TelemetryAi/SpanMetricsStepPanel";
import { doesInsightOfferSpanMetricsStep } from "../../../Components/TelemetryAi/SpanMetricsStepCopy";
import ChatActivityFeed from "../../../Components/AIChat/ChatActivityFeed";
import { openAskAi } from "../../../Components/AIChat/AskAiEvents";
import useAiOffered from "../../../Utils/UseAiOffered";
import { toActivityFeedRun } from "../../../Components/AIChat/ActivityFeedRun";
import AiRunFailureNotice from "../../../Components/AI/AiRunFailureNotice";
import { formatAiRunTime } from "../../../Components/AI/AiRunFailureWords";
import ServiceElement from "../../../Components/Service/ServiceElement";
import {
  AIInsightExplorerLink,
  buildInsightInvestigationLink,
  buildMetricExplorerRoute,
  getEvidenceWindow,
} from "../../../Utils/AIInsightExplorerLinks";
import {
  AIInsightResource,
  getAIInsightResource,
} from "../../../Utils/AIInsightResource";
import { getUsedByRowRoute } from "../../../Components/UsedBy/UsedByWords";
import { buildTraceViewRoute } from "../../../Utils/LogsCrossSignalPivot";
import { formatDroppedScopeHint } from "../../../Utils/MetricsCrossSignalPivot";
import {
  AIInsightMetricShape,
  buildAIInsightMonitorRoute,
  getAIInsightMonitorBlocker,
  isAIInsightMonitorOffered,
} from "../../../Utils/AIInsightMonitorPrefill";
import {
  fetchAIInsightMetricShape,
  toAIInsightMonitorInput,
} from "../../../Utils/AIInsightMonitorData";
import AIRun from "Common/Models/DatabaseModels/AIRun";
import AIRunEvent from "Common/Models/DatabaseModels/AIRunEvent";
import AIInsight from "Common/Models/DatabaseModels/AIInsight";
import AIAgentTaskPullRequest from "Common/Models/DatabaseModels/AIAgentTaskPullRequest";
import FixProductionReport, {
  parseFixProductionReport,
} from "Common/Types/AI/FixProductionReport";
import FixProductionStatus from "Common/Types/AI/FixProductionStatus";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import ListResult from "Common/Types/BaseDatabase/ListResult";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import Service from "Common/Models/DatabaseModels/Service";
import AIRunStatus, { AIRunStatusHelper } from "Common/Types/AI/AIRunStatus";
import AIInsightType from "Common/Types/AI/AIInsightType";
import AIInsightHumanVerdict from "Common/Types/AI/AIInsightHumanVerdict";
import AIInsightStatus, {
  AIInsightStatusHelper,
} from "Common/Types/AI/AIInsightStatus";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import OneUptimeDate from "Common/Types/Date";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import Icon from "Common/UI/Components/Icon/Icon";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import MarkdownViewer from "Common/UI/Components/Markdown.tsx/LazyMarkdownViewer";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import Navigation from "Common/UI/Utils/Navigation";
import PermissionGate, {
  ModelAction,
  PermissionGateResult,
} from "Common/UI/Utils/PermissionGate";
import Link from "Common/UI/Components/Link/Link";
import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
} from "react";
import { useParams } from "react-router-dom";
import useVisibilityAwareInterval from "Common/UI/Hooks/useVisibilityAwareInterval";
import useTranslator from "Common/UI/Utils/UseTranslator";
import {
  translatableTerm,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";

const POLL_INTERVAL_MS: number = 5000;
/*
 * The latest steps of a triage show; the rest fold under "Show earlier
 * steps" (issue #6437). The server sends the newest 500 events.
 */
const MAX_VISIBLE_STEPS: number = 8;

type InsightAction = "confirm" | "dismiss" | "resolve" | "reopen";

const ACTION_ROUTES: Record<InsightAction, string> = {
  confirm: "/ai-insight/verdict",
  dismiss: "/ai-insight/verdict",
  resolve: "/ai-insight/resolve",
  reopen: "/ai-insight/reopen",
};

/*
 * The insight detail: the deterministic evidence (detail markdown written
 * by the detector), the live AI triage panel (same glass-box ChatActivityFeed
 * the AI investigations use), a link to the fix task when one was
 * queued, and the one-click human actions (confirm/dismiss/resolve/reopen)
 * that feed the AI's measured per-detector precision. Every one of those
 * actions is reversible from this page — including after the insight closes.
 */
const AIInsightView: FunctionComponent = (): ReactElement => {
  const translator: Translator = useTranslator();
  const isAiOffered: boolean = useAiOffered();
  /*
   * The id must come from useParams (a stable string), NOT from
   * Navigation.getLastParamAsObjectID(): that helper mints a fresh ObjectID
   * object on every render, and using it as a useCallback dependency made
   * every render rebuild the fetchers, which re-ran the fetch effect, whose
   * setState re-rendered — an unbounded refetch loop that kept the page
   * spinning forever.
   */
  const { id } = useParams();
  const modelId: ObjectID = useMemo(() => {
    return new ObjectID(id || "");
  }, [id]);

  const [insight, setInsight] = useState<AIInsight | null>(null);
  const [insightError, setInsightError] = useState<string | null>(null);
  /*
   * Status and verdict live outside the insight object so the action
   * buttons can update them optimistically and roll back on error without
   * cloning the model.
   */
  const [status, setStatus] = useState<AIInsightStatus | null>(null);
  const [humanVerdict, setHumanVerdict] =
    useState<AIInsightHumanVerdict | null>(null);

  /*
   * Merged is not fixed: what production showed once the fix task's pull
   * request merged (FixProductionVerifier) - it is what resolves the
   * insight, or puts it back in front of people.
   */
  const [fixProduction, setFixProduction] =
    useState<FixProductionReport | null>(null);

  const [triageRun, setTriageRun] = useState<AIRun | null>(null);
  const [triageEvents, setTriageEvents] = useState<Array<AIRunEvent>>([]);
  // Whether the triage's first steps were left out (issue #6489).
  const [hasEarlierTriageEvents, setHasEarlierTriageEvents] =
    useState<boolean>(false);
  /*
   * Whether this reader may start a triage that did not finish again: the
   * server says (issue #6438).
   */
  const [mayTryAgainTriage, setMayTryAgainTriage] = useState<boolean>(false);
  // The triage's Activity heading, which names its list of steps.
  const triageActivityHeadingId: string = useId();
  const [hasLoadedOnce, setHasLoadedOnce] = useState<boolean>(false);
  const triageSignatureRef: React.MutableRefObject<string> = useRef<string>("");

  const [isSavingAction, setIsSavingAction] = useState<boolean>(false);
  const [actionError, setActionError] = useState<InsightActionRefusal | null>(
    null,
  );
  /*
   * Guards a polled refetch from clobbering the optimistic status/verdict
   * while a save is in flight; once the POST settles, the server value is
   * the source of truth again.
   */
  const isSavingActionRef: React.MutableRefObject<boolean> =
    useRef<boolean>(false);

  const fetchInsight: () => Promise<void> =
    useCallback(async (): Promise<void> => {
      try {
        const item: AIInsight | null = await ModelAPI.getItem<AIInsight>({
          modelType: AIInsight,
          id: modelId,
          select: {
            title: true,
            insightType: true,
            severity: true,
            status: true,
            humanVerdict: true,
            humanVerdictAt: true,
            serviceName: true,
            telemetryServiceId: true,
            resourceType: true,
            resourceId: true,
            telemetryExceptionId: true,
            traceId: true,
            metricName: true,
            evidence: true,
            firstSeenAt: true,
            lastSeenAt: true,
            occurrenceCount: true,
            detailMarkdown: true,
            triageSummaryMarkdown: true,
            classification: true,
            fixAiRunId: true,
          },
        });

        setInsight(item);
        if (item && !isSavingActionRef.current) {
          setStatus(item.status || null);
          setHumanVerdict(item.humanVerdict || null);
        }
        setInsightError(null);
      } catch (err) {
        // Rendered only while no insight has loaded (see below).
        setInsightError(API.getFriendlyMessage(err));
      }
    }, [modelId]);

  /*
   * The live triage panel: {run, events} from the dedicated endpoint —
   * triage runs are system-authored AIRuns hidden from the generic CRUD.
   * Best-effort: a missing run simply renders nothing.
   */
  const fetchTriage: () => Promise<void> =
    useCallback(async (): Promise<void> => {
      try {
        const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
          await API.post<JSONObject>({
            url: URL.fromString(APP_API_URL.toString()).addRoute(
              "/ai-insight/triage-run",
            ),
            data: { insightId: modelId.toString() },
            headers: ModelAPI.getCommonHeaders(),
          });

        if (response instanceof HTTPErrorResponse) {
          return;
        }

        const data: JSONObject = response.data as JSONObject;
        const runJson: JSONObject | null =
          (data["run"] as JSONObject | null) || null;
        const eventsJson: JSONArray = (data["events"] as JSONArray) || [];

        if (!runJson) {
          return;
        }

        const hasEarlierEvents: boolean = data["hasEarlierEvents"] === true;
        /*
         * Skip re-render when nothing changed: the run, its status, and its
         * latest event - past the read's cap a run's newest events are
         * always as many, so their count alone no longer says that a new
         * one came in (issue #6489).
         */
        const runStatus: string =
          (runJson["status"] as string | undefined) || "none";
        const lastEventId: string = String(
          (eventsJson[eventsJson.length - 1] as JSONObject | undefined)?.[
            "_id"
          ] || "",
        );
        const signature: string = `${String(runJson["_id"] || "")}:${runStatus}:${eventsJson.length}:${lastEventId}:${String(hasEarlierEvents)}:${String(data["mayTryAgain"] === true)}`;
        if (signature !== triageSignatureRef.current) {
          triageSignatureRef.current = signature;
          setMayTryAgainTriage(data["mayTryAgain"] === true);
          setHasEarlierTriageEvents(hasEarlierEvents);
          setTriageRun(AIRun.fromJSONObject(runJson, AIRun));
          setTriageEvents(
            AIRunEvent.fromJSONArray(
              eventsJson as Array<JSONObject>,
              AIRunEvent,
            ),
          );
        }
      } catch {
        // Best-effort panel — never surface an error here.
      }
    }, [modelId]);

  useEffect(() => {
    Promise.all([fetchInsight(), fetchTriage()])
      .catch(() => {
        // handled inside the fetchers
      })
      .finally(() => {
        setHasLoadedOnce(true);
      });
  }, [fetchInsight, fetchTriage]);

  // Poll while the triage run can still make progress.
  const isTriageActive: boolean = Boolean(
    triageRun?.status && !AIRunStatusHelper.isTerminalStatus(triageRun.status),
  );

  /*
   * Only while the tab is shown, a read at a time: a triage stuck short of
   * its end (its worker gone) would otherwise be read every few seconds for
   * as long as a forgotten tab stays open. Coming back to the tab reads it
   * once at once.
   */
  useVisibilityAwareInterval(
    (): Promise<void> => {
      return fetchTriage().catch(() => {
        // handled inside fetchTriage
      });
    },
    isTriageActive ? POLL_INTERVAL_MS : null,
  );

  // The fix task's pull request verdict, read once per fix task.
  const fixAiRunId: string | undefined = insight?.fixAiRunId?.toString();

  /*
   * The fix task itself: where it stands, read again while it moves - what
   * the Fix Task card shows and the status says.
   */
  const fixTasks: InsightFixTasks = useInsightFixTasks([fixAiRunId]);
  const fixTask: CodeTaskSummaryJSON | undefined = fixAiRunId
    ? fixTasks.tasks.get(fixAiRunId.toLowerCase())
    : undefined;

  useEffect(() => {
    setFixProduction(null);

    if (!fixAiRunId) {
      return;
    }

    let isCurrent: boolean = true;

    const readVerdict: () => Promise<void> = async (): Promise<void> => {
      const result: ListResult<AIAgentTaskPullRequest> =
        await ModelAPI.getList<AIAgentTaskPullRequest>({
          modelType: AIAgentTaskPullRequest,
          query: { aiRunId: new ObjectID(fixAiRunId) },
          limit: 5,
          skip: 0,
          select: {
            _id: true,
            codeRepositoryId: true,
            mergeCommitSha: true,
            productionStatus: true,
            productionCheck: true,
            productionSummary: true,
            productionStatusAt: true,
          },
          sort: { productionStatusAt: SortOrder.Descending },
        });

      for (const pullRequest of result.data) {
        const isRegressed: boolean =
          pullRequest.productionStatus === FixProductionStatus.Regressed;
        const report: FixProductionReport | undefined =
          parseFixProductionReport({
            status: pullRequest.productionStatus,
            check: pullRequest.productionCheck,
            summary: pullRequest.productionSummary,
            ...(isRegressed && pullRequest.id
              ? { pullRequestId: pullRequest.id.toString() }
              : {}),
            ...(isRegressed &&
            pullRequest.mergeCommitSha &&
            pullRequest.codeRepositoryId
              ? { canRevert: true }
              : {}),
          });

        if (report && isCurrent) {
          setFixProduction(report);
          return;
        }
      }
    };

    readVerdict().catch(() => {
      // The verdict adds to the fix task's link; the link stands without it.
    });

    return () => {
      isCurrent = false;
    };
  }, [fixAiRunId]);

  /*
   * What production showed of the task's pull request, whichever of its
   * turns opened it (#9812): a fix asked again from Code (Try again) opens
   * its pull request on a later turn of the task, which a read by the
   * task's id never finds. The task's summary carries the pull request it
   * shows, from any turn; the read above stays for a reader the summary
   * leaves out (one who may not read the task's repository in Code).
   */
  const shownFixProduction: FixProductionReport | null =
    parseFixProductionReport(fixTask?.pullRequest?.production) || fixProduction;

  /*
   * When the triage run lands, refetch the insight once — the runner posts
   * triageSummaryMarkdown onto the insight as it completes.
   */
  const wasTriageActiveRef: React.MutableRefObject<boolean> =
    useRef<boolean>(false);
  useEffect(() => {
    if (wasTriageActiveRef.current && !isTriageActive) {
      fetchInsight().catch(() => {
        // handled inside fetchInsight
      });
    }
    wasTriageActiveRef.current = isTriageActive;
  }, [isTriageActive, fetchInsight]);

  /*
   * The open state a reopened insight returns to — kept in step with
   * AIInsightService.getReopenStatus so the optimistic pill matches what the
   * server writes. FixOpened when an AI fix task is attached to the insight,
   * ActionRequired otherwise.
   */
  const reopenStatus: AIInsightStatus = insight?.fixAiRunId
    ? AIInsightStatus.FixOpened
    : AIInsightStatus.ActionRequired;

  /*
   * The one-click human actions. Optimistic — the pills update immediately;
   * a failed POST rolls status/verdict back and shows the error inline, and
   * a successful one refetches so the server's copy (which owns the rules
   * below) is what stays on screen.
   *
   * Confirm records the verdict and leaves the status, EXCEPT on an insight
   * closed as Dismissed: "this was real" contradicts "closed as noise", so
   * confirming reopens it. Dismiss records the verdict and closes it.
   * Resolve closes it as handled (implying Confirmed when no verdict was
   * recorded). Reopen undoes either terminal state and clears the verdict.
   * Every one of these is reversible — that is the point of Reopen.
   */
  const performAction: (action: InsightAction) => Promise<void> = useCallback(
    async (action: InsightAction): Promise<void> => {
      const previousStatus: AIInsightStatus | null = status;
      const previousVerdict: AIInsightHumanVerdict | null = humanVerdict;

      setIsSavingAction(true);
      isSavingActionRef.current = true;
      setActionError(null);

      if (action === "confirm") {
        setHumanVerdict(AIInsightHumanVerdict.Confirmed);
        if (previousStatus === AIInsightStatus.Dismissed) {
          setStatus(reopenStatus);
        }
      } else if (action === "dismiss") {
        setHumanVerdict(AIInsightHumanVerdict.Dismissed);
        setStatus(AIInsightStatus.Dismissed);
      } else if (action === "resolve") {
        setStatus(AIInsightStatus.Resolved);
        if (!previousVerdict) {
          setHumanVerdict(AIInsightHumanVerdict.Confirmed);
        }
      } else {
        setStatus(reopenStatus);
        setHumanVerdict(null);
      }

      let didSave: boolean = false;

      try {
        const payload: JSONObject =
          action === "confirm" || action === "dismiss"
            ? {
                insightId: modelId.toString(),
                verdict:
                  action === "confirm"
                    ? AIInsightHumanVerdict.Confirmed
                    : AIInsightHumanVerdict.Dismissed,
              }
            : { insightId: modelId.toString() };

        const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
          await API.post<JSONObject>({
            url: URL.fromString(APP_API_URL.toString()).addRoute(
              ACTION_ROUTES[action],
            ),
            data: payload,
            headers: ModelAPI.getCommonHeaders(),
          });

        if (response instanceof HTTPErrorResponse) {
          throw response;
        }

        didSave = true;
      } catch (err) {
        // Roll back the optimistic update.
        setStatus(previousStatus);
        setHumanVerdict(previousVerdict);
        // Its message and its code, worded when drawn (InsightActionError).
        setActionError(readInsightActionRefusal(err));
      }

      setIsSavingAction(false);
      isSavingActionRef.current = false;

      /*
       * Reconcile with the server. The optimistic branches above duplicate
       * server-side rules, so anything they get wrong would otherwise sit on
       * screen until the next navigation. The ref is already cleared, so
       * this refetch is allowed to overwrite status/verdict.
       */
      if (didSave) {
        await fetchInsight();
      }
    },
    [status, humanVerdict, modelId, reopenStatus, fetchInsight],
  );

  const insightType: string | undefined = insight?.insightType;

  // The per-detector "prove or disprove me in the explorer" deep link.
  const investigationLink: AIInsightExplorerLink | null = useMemo(() => {
    if (!insight) {
      return null;
    }

    return buildInsightInvestigationLink({
      insightType: insight.insightType,
      serviceName: insight.serviceName,
      serviceId: insight.telemetryServiceId?.toString(),
      resourceType: insight.resourceType,
      resourceId: insight.resourceId?.toString(),
      telemetryExceptionId: insight.telemetryExceptionId?.toString(),
      metricName: insight.metricName,
      lastSeenAt: insight.lastSeenAt,
      spikeWindowMinutes: insight.evidence?.logSpike?.windowMinutes,
      profile: insight.evidence?.profile,
      trace: insight.evidence?.trace,
      log: insight.evidence?.log,
      metric: insight.evidence?.metric,
      rumFrustration: insight.evidence?.rumFrustration,
      rumWebVitals: insight.evidence?.rumWebVitals,
      productFunnel: insight.evidence?.productFunnel,
    });
  }, [insight]);

  /*
   * What a drifting metric IS, for the Create Monitor button: a cumulative
   * counter or a histogram cannot carry a threshold from this insight, and
   * saying so here beats a form that opens on a monitor that never clears.
   * MetricDrift only, one newest-point read, and best-effort — while it is
   * unknown the button stays available (Monitor Create checks again).
   */
  const [metricShape, setMetricShape] = useState<AIInsightMetricShape | null>(
    null,
  );

  const driftMetricName: string =
    insightType === AIInsightType.MetricDrift
      ? insight?.metricName || insight?.evidence?.metricDrift?.metricName || ""
      : "";
  const driftEntityId: string =
    insightType === AIInsightType.MetricDrift
      ? insight?.evidence?.metricDrift?.primaryEntityId || ""
      : "";

  useEffect(() => {
    if (!driftMetricName) {
      return;
    }

    let isCancelled: boolean = false;

    fetchAIInsightMetricShape({
      metricName: driftMetricName,
      primaryEntityId: driftEntityId || undefined,
    })
      .then((shape: AIInsightMetricShape | null) => {
        if (!isCancelled) {
          setMetricShape(shape);
        }
      })
      .catch(() => {
        // Best-effort — an unknown shape is not held against the metric.
      });

    return () => {
      isCancelled = true;
    };
  }, [driftMetricName, driftEntityId]);

  if (!hasLoadedOnce) {
    return <PageSkeleton />;
  }

  if (insightError && !insight) {
    return <ErrorMessage message={insightError} />;
  }

  if (!insight) {
    return <ErrorMessage message="Insight not found" />;
  }

  const isTerminal: boolean = Boolean(
    status && AIInsightStatusHelper.isTerminalStatus(status),
  );
  const isDismissed: boolean = status === AIInsightStatus.Dismissed;
  // Why it does not ask for attention, while it is only noted.
  const notedReason: InsightNotedReason | undefined =
    status === AIInsightStatus.Detected
      ? getInsightNotedReason(insight)
      : undefined;
  // Why it stands where it does, when no person put it there.
  const reason: InsightReason | undefined =
    isTerminal && !humanVerdict ? getInsightClosedReason(insight) : notedReason;

  /*
   * A button is disabled only when pressing it would change nothing — never
   * merely because the insight is closed. Confirm still has work to do on a
   * dismissed insight (it reopens it) even when the verdict is already
   * Confirmed, and Dismiss still has work to do on a Resolved one that was
   * dismissed earlier. Getting this wrong is what made Confirm look broken:
   * a disabled button in this design keeps its enabled styling, so a click
   * that the browser drops is indistinguishable from one that did nothing.
   */
  const isConfirmNoOp: boolean =
    humanVerdict === AIInsightHumanVerdict.Confirmed && !isDismissed;
  const isDismissNoOp: boolean =
    humanVerdict === AIInsightHumanVerdict.Dismissed && isDismissed;

  /*
   * Create Monitor: the way from a quiet insight to an incident the next time
   * it happens. Gated on creating monitors like every other way into Monitor
   * Create — hidden while the permission snapshot cannot say, disabled with
   * the reason when it says no — and disabled with the reason when this
   * insight cannot become a monitor yet. A kind no monitor could ever watch
   * (missing tracing) draws no button at all.
   */
  const createMonitorGate: PermissionGateResult = PermissionGate.check(
    new Monitor(),
    ModelAction.Create,
  );
  /*
   * Slow code becomes the Profiler's own monitor: a Profiles monitor that
   * alerts when the function's share grows past a threshold
   * (ProfileMonitorPrefill), as the function panel offers it.
   */
  const profileMonitorRoute: Route | null =
    insightType === AIInsightType.ProfileHotspot
      ? getProfileInsightMonitorRoute(insight.evidence?.profile)
      : null;
  const createMonitorBlocker: string | null = profileMonitorRoute
    ? null
    : getAIInsightMonitorBlocker(toAIInsightMonitorInput(insight), {
        metricShape: metricShape,
      });
  const isCreateMonitorShown: boolean =
    isAIInsightMonitorOffered(insightType) &&
    (createMonitorGate.isAllowed || Boolean(createMonitorGate.disabledReason));
  const createMonitorDisabledReason: string | null = createMonitorGate.isAllowed
    ? createMonitorBlocker
    : createMonitorGate.disabledReason || null;

  /*
   * Try again (issue #6438): triage the insight again after its triage did
   * not finish. The server starts a new triage run, which this card reads
   * from then on; a refusal is thrown for the button to show.
   */
  const tryAgainTriage: () => Promise<void> = async (): Promise<void> => {
    const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
      await API.post<JSONObject>({
        url: URL.fromString(APP_API_URL.toString()).addRoute(
          "/ai-insight/triage-try-again",
        ),
        data: { insightId: modelId.toString() },
        headers: ModelAPI.getCommonHeaders(),
      });

    if (response instanceof HTTPErrorResponse) {
      throw response;
    }

    triageSignatureRef.current = "";
    await fetchTriage();
  };

  /*
   * A triage that waits before its next attempt - its AI provider failed
   * the last one - says when it tries again.
   */
  const triageRetryAt: Date | null =
    triageRun?.status === AIRunStatus.Queued &&
    triageRun.retryAt &&
    OneUptimeDate.isInTheFuture(triageRun.retryAt)
      ? triageRun.retryAt
      : null;

  /*
   * The triage strip: a tinted panel rather than a bare colored line, so a
   * run that is still working, one that finished and one that died are
   * distinguishable at a glance and not just by reading the sentence.
   */
  interface TriageStatusMeta {
    // In the reader's language.
    text: string;
    className: string;
    icon: IconProp;
  }

  let triageStatusMeta: TriageStatusMeta = {
    text: translator.translateText("Triage did not finish") as string,
    className: "border-red-100 bg-red-50 text-red-700",
    icon: IconProp.Alert,
  };
  let isTriageFailed: boolean = true;

  if (triageRun?.status === AIRunStatus.Running) {
    triageStatusMeta = {
      text: translator.translateText("Triaging…") as string,
      className: "border-indigo-100 bg-indigo-50 text-indigo-700",
      icon: IconProp.Sparkles,
    };
    isTriageFailed = false;
  } else if (triageRetryAt) {
    triageStatusMeta = {
      text: translator.translateTemplate("Trying again at {{time}}", {
        time: formatAiRunTime(triageRetryAt),
      }),
      className: "border-amber-100 bg-amber-50 text-amber-800",
      icon: IconProp.ArrowPath,
    };
    isTriageFailed = false;
  } else if (triageRun?.status === AIRunStatus.Queued) {
    triageStatusMeta = {
      text: translator.translateText(
        "Queued — waiting for a worker…",
      ) as string,
      className: "border-indigo-100 bg-indigo-50 text-indigo-700",
      icon: IconProp.Sparkles,
    };
    isTriageFailed = false;
  } else if (triageRun?.status === AIRunStatus.Completed) {
    triageStatusMeta = {
      text: translator.translateText("Triage complete") as string,
      className: "border-green-100 bg-green-50 text-green-700",
      icon: IconProp.Check,
    };
    isTriageFailed = false;
  }

  /*
   * The strip's pulse: a triage at work, or about to be picked up. One that
   * waits for its next attempt is not working - its strip says when it
   * tries again, and nothing on it moves until then.
   */
  const isTriageWorking: boolean = isTriageActive && !triageRetryAt;

  const facts: Array<InsightFact> = [];

  if (insight.serviceName) {
    /*
     * What the insight is about, named by its kind and opened on its own
     * page: a service through ServiceElement (the component itself suppresses
     * navigation for the synthetic "Unknown Service"), any other resource on
     * its kind's page. Told by its ID, never by its name: a cluster may be
     * called like a service. Plain text when the insight says no ID.
     */
    const resource: AIInsightResource | null = getAIInsightResource(insight);
    const resourceRoute: Route | null = resource
      ? getUsedByRowRoute(resource.kind, resource.id)
      : null;
    let value: string | ReactElement = insight.serviceName;

    if (resourceRoute) {
      value = (
        <Link
          to={resourceRoute}
          className="hover:underline"
          title={insight.serviceName}
        >
          {insight.serviceName}
        </Link>
      );
    } else if (!resource && insight.telemetryServiceId) {
      const service: Service = new Service();
      service.id = insight.telemetryServiceId;
      service.name = insight.serviceName;

      /*
       * A long name ("storefront-checkout-service-eu-west-1-production")
       * is cut at its end, with an ellipsis: pushed to the right edge, it
       * overflowed to the left and lost its start ("eu-west-1-production").
       * Whole under the pointer (the fact's title).
       */
      value = (
        <span className="flex min-w-0 justify-end [&>*]:min-w-0">
          <ServiceElement
            service={service}
            serviceNameClassName="min-w-0 truncate"
          />
        </span>
      );
    }

    facts.push({
      label:
        resource?.name || (insight.telemetryServiceId ? "Service" : "Resource"),
      icon: IconProp.Cube,
      value,
      title: insight.serviceName,
    });
  }

  if (insight.metricName) {
    // A Metrics finding opens the metric on the hour it was read in.
    const metricRoute: Route | null = buildMetricExplorerRoute({
      metricName: insight.metricName,
      serviceName: insight.serviceName,
      lastSeenAt: insight.lastSeenAt,
      window: insight.evidence?.metric
        ? getEvidenceWindow(insight.evidence.metric)
        : null,
    });

    facts.push({
      label: "Metric",
      icon: IconProp.ChartBar,
      value: metricRoute ? (
        <Link
          to={metricRoute}
          className="hover:underline"
          title={insight.metricName}
        >
          {insight.metricName}
        </Link>
      ) : (
        insight.metricName
      ),
      title: insight.metricName,
    });
  }

  if (insight.traceId) {
    // The representative slow trace a latency regression was drilled from.
    facts.push({
      label: "Sample trace",
      icon: IconProp.RectangleStack,
      value: (
        <Link
          to={buildTraceViewRoute(insight.traceId)}
          className="hover:underline"
          title={insight.traceId}
        >
          {insight.traceId}
        </Link>
      ),
      title: insight.traceId,
    });
  }

  /*
   * In the reader's language: glued together from English ("5 times"), it
   * read English on every translated page.
   */
  facts.push({
    label: "Detections",
    icon: IconProp.Refresh,
    value:
      insight.occurrenceCount === 1
        ? translator.translateText("Once") || "Once"
        : translator.translatePlural(
            { one: "{{count}} time", other: "{{count}} times" },
            insight.occurrenceCount || 0,
          ),
  });

  if (insight.firstSeenAt) {
    facts.push({
      label: "First seen",
      icon: IconProp.Clock,
      value: OneUptimeDate.fromNow(insight.firstSeenAt),
      title: OneUptimeDate.getDateAsLocalFormattedString(insight.firstSeenAt),
    });
  }

  if (insight.lastSeenAt) {
    facts.push({
      label: "Last seen",
      icon: IconProp.Clock,
      value: OneUptimeDate.fromNow(insight.lastSeenAt),
      title: OneUptimeDate.getDateAsLocalFormattedString(insight.lastSeenAt),
    });
  }

  return (
    <div className="space-y-5">
      {/* Overview: what was found, where it stands, and the one-click actions. */}
      <section className="overflow-hidden rounded-xl border border-gray-200 bg-white shadow-sm">
        <div className="px-5 py-6 md:px-6">
          {/*
           * The actions sit beside the title only on a wide screen: beside
           * the page's side menu at a laptop's width they left a long title
           * a column a few words wide.
           */}
          <div className="flex flex-col gap-4 2xl:flex-row 2xl:items-start 2xl:justify-between">
            <div className="flex min-w-0 items-start gap-4">
              <span
                className={`flex h-12 w-12 flex-shrink-0 items-center justify-center rounded-xl ${getSeverityTileClasses(
                  insight.severity,
                )}`}
              >
                <Icon
                  icon={getInsightTypeIcon(insight.insightType)}
                  className="h-6 w-6"
                />
              </span>
              <div className="min-w-0">
                {/*
                 * A title names what the service named - a metric, an
                 * attribute, an operation - often one long word: it breaks
                 * anywhere rather than run past the card's edge on a phone.
                 */}
                <h2
                  className="text-lg font-semibold leading-6 text-gray-900 [overflow-wrap:anywhere]"
                  data-testid="ai-insight-title"
                >
                  <InsightTitleText text={insight.title || ""} />
                </h2>
                <div className="mt-2 flex flex-wrap items-center gap-1.5">
                  {getInsightTypeElement(insight.insightType)}
                  {getSeverityElement(insight.severity)}
                  {getStatusElement(status || undefined, fixTask, notedReason)}
                  {getHumanVerdictElement(humanVerdict)}
                </div>
              </div>
            </div>

            {/*
             * The actions stay on the page after the insight closes. Hiding
             * them was the whole bug: a dismissal is a one-click terminal
             * state that ALSO suppresses the fingerprint for the store's
             * cooldown, and with the bar gone a misclick was unrecoverable
             * from the UI. Reopen replaces Resolve once the insight closes —
             * "close as handled" has nothing left to do on a closed insight,
             * while the verdict stays changeable in both directions. It also
             * brings back one that is only noted because its triage found it
             * to be expected.
             */}
            <div className="flex flex-shrink-0 flex-wrap items-center gap-2">
              {investigationLink ? (
                /*
                 * The per-detector deep link into the explorer that can
                 * prove or disprove this finding — scoped to the service,
                 * severity/metric and detection window the detector looked
                 * at. Scope the target grammar cannot carry is named in the
                 * tooltip rather than silently narrowed.
                 */
                <Button
                  title={investigationLink.label}
                  icon={investigationLink.icon}
                  buttonStyle={ButtonStyleType.PRIMARY}
                  buttonSize={ButtonSize.Small}
                  tooltip={[
                    translator.translateText(
                      "Opens the telemetry slice this insight was detected on.",
                    ) ||
                      "Opens the telemetry slice this insight was detected on.",
                    formatDroppedScopeHint(
                      investigationLink.dropped,
                      translator,
                    ),
                  ]
                    .filter((sentence: string) => {
                      return sentence.length > 0;
                    })
                    .join(" ")}
                  onClick={() => {
                    Navigation.navigate(investigationLink.route);
                  }}
                />
              ) : (
                <></>
              )}
              {isCreateMonitorShown ? (
                <Button
                  title="Create Monitor"
                  icon={IconProp.Bell}
                  buttonStyle={ButtonStyleType.OUTLINE}
                  buttonSize={ButtonSize.Small}
                  disabled={Boolean(createMonitorDisabledReason)}
                  tooltip={
                    createMonitorDisabledReason ||
                    (profileMonitorRoute
                      ? "Opens a monitor on this function's share of the time, set above what it takes now. Save it to be alerted when it grows past that."
                      : "Opens a new monitor pre-filled from this insight. Review the threshold and save it, and the next time this happens the monitor opens an incident.")
                  }
                  onClick={() => {
                    Navigation.navigate(
                      profileMonitorRoute ||
                        buildAIInsightMonitorRoute(modelId.toString()),
                    );
                  }}
                />
              ) : (
                <></>
              )}
              {isAiOffered ? (
                <Button
                  title="Ask AI"
                  icon={IconProp.Sparkles}
                  buttonStyle={ButtonStyleType.OUTLINE}
                  buttonSize={ButtonSize.Small}
                  dataTestId="ai-insight-ask-ai"
                  tooltip="Ask OneUptime AI about this insight in context."
                  onClick={() => {
                    openAskAi();
                  }}
                />
              ) : (
                <></>
              )}
              <Button
                title="Confirm"
                icon={IconProp.Check}
                buttonStyle={ButtonStyleType.SUCCESS_OUTLINE}
                buttonSize={ButtonSize.Small}
                disabled={isSavingAction || isConfirmNoOp}
                tooltip={
                  isDismissed
                    ? "This finding was real — records a Confirmed verdict and puts the insight back in the queue."
                    : "Records that this finding was real and worth surfacing."
                }
                onClick={() => {
                  performAction("confirm").catch(() => {
                    // handled inside performAction
                  });
                }}
              />
              <Button
                title="Dismiss (turn down)"
                icon={IconProp.Close}
                buttonStyle={ButtonStyleType.HOVER_DANGER_OUTLINE}
                buttonSize={ButtonSize.Small}
                disabled={isSavingAction || isDismissNoOp}
                tooltip="Records a Dismissed verdict and closes the insight as noise."
                onClick={() => {
                  performAction("dismiss").catch(() => {
                    // handled inside performAction
                  });
                }}
              />
              {isTerminal || notedReason?.isReopenOffered ? (
                <Button
                  title="Reopen"
                  icon={IconProp.Refresh}
                  buttonStyle={ButtonStyleType.OUTLINE}
                  buttonSize={ButtonSize.Small}
                  disabled={isSavingAction}
                  tooltip={
                    isTerminal
                      ? "Undo: puts the insight back in the queue and clears the verdict."
                      : undefined
                  }
                  onClick={() => {
                    performAction("reopen").catch(() => {
                      // handled inside performAction
                    });
                  }}
                />
              ) : (
                <></>
              )}
              {isTerminal ? (
                <></>
              ) : (
                <Button
                  title="Resolve"
                  icon={IconProp.CheckCircle}
                  buttonStyle={ButtonStyleType.OUTLINE}
                  buttonSize={ButtonSize.Small}
                  disabled={isSavingAction}
                  tooltip="Closes the insight as handled."
                  onClick={() => {
                    performAction("resolve").catch(() => {
                      // handled inside performAction
                    });
                  }}
                />
              )}
            </div>
          </div>

          {/*
           * Why it did not save, in the reader's language when the server
           * refused it with a code (#8052): the insight is gone, or closed
           * already.
           */}
          {actionError ? (
            <div className="mt-4">
              <InsightActionError refusal={actionError} />
            </div>
          ) : (
            <></>
          )}
        </div>

        {/*
         * Says why a noted insight asks for nothing, why OneUptime closed
         * one, what a closed insight means and — the part that was missing —
         * that it is not a dead end.
         */}
        <p className="border-t border-gray-100 bg-gray-50 px-5 py-3 text-xs text-gray-500 md:px-6">
          {reason ? (
            <>
              <InsightReasonSentence reason={reason} />{" "}
            </>
          ) : (
            <></>
          )}
          {isTerminal
            ? translator.translateTemplate(
                "This insight is closed as {{status}}. OneUptime does not reopen it, and files a new one if this happens again, but you can reopen it here, or change your answer, at any time.",
                {
                  status: translatableTerm(getStatusLabel(status || undefined)),
                },
              )
            : translator.translateText(
                "Confirm it if it was worth raising, or dismiss it if not: your answer tells OneUptime which of its findings help. Resolve it once it has been handled.",
              )}
        </p>
      </section>

      {/*
       * Two columns from xl up: the evidence and the AI's reasoning are prose
       * and want a readable measure, not the full width of a 27" display,
       * and the facts read better as a scannable rail beside them.
       */}
      <div className="grid grid-cols-1 gap-5 xl:grid-cols-3">
        <div className="min-w-0 space-y-5 xl:col-span-2">
          {/*
           * What OneUptime AI made of it comes first once it has: whoever
           * opens a finding wants to know what is wrong and what to do
           * (issue #14343). The verdict is the title's badge.
           */}
          {insight.triageSummaryMarkdown ? (
            <InsightPanel
              title="AI Triage"
              icon={IconProp.Sparkles}
              badge={getTriageVerdictElement(insight.classification)}
            >
              <InsightTriageReport
                reportMarkdown={insight.triageSummaryMarkdown}
                insightId={modelId.toString()}
              />
            </InsightPanel>
          ) : (
            <></>
          )}

          {/*
           * What the finding rests on, in a reader's words: the numbers
           * OneUptime counted in the telemetry when it filed it (the
           * detector's own, deterministic - no AI wrote them). It said
           * "deterministic evidence ... baselines and multipliers written by
           * the detector at detect time".
           */}
          <InsightPanel
            title="Evidence"
            icon={IconProp.ClipboardDocumentCheck}
            description="What OneUptime measured in your telemetry when it found this. Not written by AI."
          >
            {insight.detailMarkdown ? (
              /*
               * safeMode is mandatory here: the detectors interpolate raw
               * telemetry into this markdown (NewExceptionDetector and
               * ExceptionSpikeDetector push `exception.message` in verbatim,
               * not even fenced), and an exception message is
               * attacker-influenceable — anything that reaches an
               * instrumented service can shape it. Without safeMode a message
               * carrying `![](https://attacker/p.png)` becomes a zero-click
               * tracking beacon that fires in a privileged member's browser,
               * and `[click](https://attacker/…)` becomes a phishing link
               * wearing our chrome. safeMode neutralizes links, images and
               * mermaid on the PARSED tree, so no CommonMark syntax trick can
               * smuggle either past the parser.
               */
              <MarkdownViewer text={insight.detailMarkdown} safeMode={true} />
            ) : (
              <p className="text-sm text-gray-500">
                {translator.translateText("No evidence was recorded.")}
              </p>
            )}
          </InsightPanel>

          {triageRun && !insight.triageSummaryMarkdown ? (
            <InsightPanel
              title="AI Triage"
              icon={IconProp.Sparkles}
              description="OneUptime AI looked into this without changing anything: the likely cause, what it affects and what to do first, with the evidence for each."
            >
              <div className="space-y-5">
                {isTriageFailed ? (
                  /*
                   * What stopped it, in words to act on, how many times it
                   * was tried, and Try again (issues #6437, #6438).
                   */
                  <AiRunFailureNotice
                    title="Triage did not finish"
                    events={triageEvents}
                    errorMessage={triageRun.errorMessage}
                    onTryAgain={mayTryAgainTriage ? tryAgainTriage : undefined}
                    testId="ai-triage-failure"
                  />
                ) : (
                  <div
                    data-testid="ai-triage-status"
                    className={`flex items-center gap-2 rounded-lg border px-3 py-2 text-sm font-medium ${triageStatusMeta.className}`}
                  >
                    <span className="flex-shrink-0">
                      <Icon icon={triageStatusMeta.icon} className="h-4 w-4" />
                    </span>
                    <span className="min-w-0 break-words">
                      {triageStatusMeta.text}
                    </span>
                    {isTriageWorking ? (
                      <span
                        aria-hidden="true"
                        data-testid="ai-triage-status-pulse"
                        className="ms-auto inline-block h-2 w-2 flex-shrink-0 rounded-full bg-indigo-500 motion-safe:animate-ping"
                      />
                    ) : (
                      <></>
                    )}
                  </div>
                )}

                {/*
                  The steps under a heading of their own, as the
                  investigation card shows them: the strip or the notice
                  above already says where the triage stands, so the list
                  is not drawn as a second message (a chat bubble that said
                  "Triaging…" again under the strip that said it).
                */}
                {triageEvents.length > 0 ? (
                  <section
                    aria-labelledby={triageActivityHeadingId}
                    data-testid="ai-triage-activity"
                  >
                    <h3
                      id={triageActivityHeadingId}
                      className="text-sm font-medium text-gray-900"
                    >
                      {translator.translateText("Activity")}
                    </h3>
                    <div className="mt-3">
                      <ChatActivityFeed
                        events={triageEvents}
                        hideChrome={true}
                        showLiveIndicator={false}
                        maxVisibleSteps={MAX_VISIBLE_STEPS}
                        run={toActivityFeedRun(triageRun)}
                        showStepTimes={true}
                        hasEarlierEvents={hasEarlierTriageEvents}
                      />
                    </div>
                  </section>
                ) : (
                  <></>
                )}
              </div>
            </InsightPanel>
          ) : (
            <></>
          )}
        </div>

        <div className="min-w-0 space-y-5">
          {/*
           * Slow code with no fix yet: "Fix with AI", as the Profiler offers
           * it for the function - what an AI rule that asks before fixing
           * leaves to a person. The task names this finding, and the
           * finding links the task once it starts.
           */}
          {doesInsightOfferProfileFix({
            insightType: insight.insightType,
            status: status,
            fixAiRunId: insight.fixAiRunId,
            evidence: insight.evidence,
          }) ? (
            <ProfileFixStrip
              request={getProfileInsightFixRequest(insight.evidence?.profile)!}
              insightId={modelId.toString()}
              // The page already says what was found, twice.
              isFindingShown={false}
              onTaskStarted={() => {
                fetchInsight().catch(() => {
                  // handled inside fetchInsight
                });
              }}
            />
          ) : (
            <></>
          )}

          {/*
           * A slow, failing or under-traced operation, or an error, missing
           * or noisy log, with no fix yet: "Fix with AI" - the pull request
           * OneUptime AI would open on its own, what an AI rule that asks
           * before fixing leaves to a person. The task names this finding,
           * and the finding links the task. Its evidence lets the lead say
           * what the pull request does for what the logs lack.
           */}
          {doesInsightOfferTelemetryAiFix({
            insightType: insight.insightType,
            status: status,
            fixAiRunId: insight.fixAiRunId,
          }) ? (
            <TelemetryAiFixStrip
              insightId={modelId.toString()}
              insightType={insight.insightType}
              evidence={insight.evidence}
              onTaskStarted={() => {
                fetchInsight().catch(() => {
                  // handled inside fetchInsight
                });
              }}
            />
          ) : (
            <></>
          )}

          {/*
           * A service with no metrics for its requests, not being fixed in
           * code yet: the way past it that changes no code - the
           * OpenTelemetry Collector records them from the traces it already
           * sends (its span metrics step).
           */}
          {doesInsightOfferSpanMetricsStep({
            insightType: insight.insightType,
            status: status,
            fixAiRunId: insight.fixAiRunId,
          }) ? (
            <SpanMetricsStepPanel />
          ) : (
            <></>
          )}

          {/*
           * The fix task first: it moves, and may want the reader (Try
           * again, Retry now, its pull request) - the facts under it do not.
           */}
          {insight.fixAiRunId ? (
            <InsightPanel
              title="Fix Task"
              icon={IconProp.Code}
              description={INSIGHT_FIX_TASK_DESCRIPTION}
            >
              <InsightFixTask
                taskId={insight.fixAiRunId.toString()}
                task={fixTask}
                isLoaded={fixTasks.isLoaded}
                onChanged={() => {
                  void fixTasks.reload();
                }}
              />
              {shownFixProduction ? (
                <FixProductionVerdict
                  production={shownFixProduction}
                  testId="ai-insight-fix-production"
                  className="mt-3"
                />
              ) : (
                <></>
              )}
            </InsightPanel>
          ) : (
            <></>
          )}

          <InsightPanel title="Details" icon={IconProp.List}>
            <InsightFactsList facts={facts} />
          </InsightPanel>

          <RelatedInsights
            insightId={modelId.toString()}
            isClosed={isTerminal}
          />
        </div>
      </div>
    </div>
  );
};

// A page of its own for each insight: one may link to another.
const AIInsightViewPage: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const { id } = useParams();

  return <AIInsightView key={id} />;
};

export default AIInsightViewPage;
