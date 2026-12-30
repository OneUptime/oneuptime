import PageComponentProps from "../../PageComponentProps";
import URL from "Common/Types/API/URL";
import ObjectID from "Common/Types/ObjectID";
import IconProp from "Common/Types/Icon/IconProp";
import OneUptimeDate from "Common/Types/Date";
import Route from "Common/Types/API/Route";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "Common/UI/Utils/Project";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import Card, { CardButtonSchema } from "Common/UI/Components/Card/Card";
import Icon, { SizeProp } from "Common/UI/Components/Icon/Icon";
import Pill from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import ConfirmModal from "Common/UI/Components/Modal/ConfirmModal";
import MarkdownViewer from "Common/UI/Components/Markdown.tsx/LazyMarkdownViewer";
import { RUNBOOK_URL } from "Common/UI/Config";
import RunbookExecution from "Common/Models/DatabaseModels/RunbookExecution";
import RunbookExecutionStatus from "Common/Types/Runbook/RunbookExecutionStatus";
import RunbookStepExecutionStatus from "Common/Types/Runbook/RunbookStepExecutionStatus";
import RunbookStepType from "Common/Types/Runbook/RunbookStepType";
import { RunbookStepExecutionState } from "Common/Types/Runbook/RunbookStepExecution";
import {
  decideRunbookStepAction,
  getStepAwaitingUser,
  RunbookStepAction,
} from "Common/Types/Runbook/RunbookStepAction";
import {
  RunbookStepWait,
  getRunbookStepWait,
} from "Common/Types/Runbook/RunbookStepApproval";
import {
  APPROVED_BY_LABEL,
  APPROVE_TO_RUN_NOTE,
  getRunWaitingTemplate,
  getWaitingStepButtonTitle,
  getWaitingStepStatusLabel,
} from "../../../Components/Runbook/RunbookExecutionWaitCopy";
import User from "Common/Models/DatabaseModels/User";
import Incident from "Common/Models/DatabaseModels/Incident";
import Alert from "Common/Models/DatabaseModels/Alert";
import ScheduledMaintenance from "Common/Models/DatabaseModels/ScheduledMaintenance";
import IncidentElement from "../../../Components/Incident/Incident";
import AlertElement from "../../../Components/Alert/Alert";
import UserElement from "../../../Components/User/User";
import AppLink from "../../../Components/AppLink/AppLink";
import PageMap from "../../../Utils/PageMap";
import ProjectUser from "../../../Utils/ProjectUser";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import { JSONObject } from "Common/Types/JSON";
import { useAsyncEffect } from "use-async-effect";
import {
  getDialogWhatFailed,
  getLoadWhatFailed,
} from "Common/UI/Utils/DialogWhatFailed";
import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useRef,
  useState,
} from "react";
import { useNavigate, useParams } from "react-router-dom";
import useVisibilityAwareInterval from "Common/UI/Hooks/useVisibilityAwareInterval";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { translateText, Translator } from "Common/UI/Utils/TranslateTemplate";
import {
  RUNBOOK_EXECUTION_TRIGGER_SELECT,
  UnattendedTriggerText,
  getRunInputs,
  getUnattendedTriggerText,
} from "../../../Components/Runbook/Triggers/RunbookExecutionTrigger";
import RunbookRunInputs from "../../../Components/Runbook/Triggers/RunbookRunInputs";
import RunbookRunElapsed from "../../../Components/Runbook/RunbookRunElapsed";
import {
  formatRunbookDuration,
  getDurationBetweenMs,
  getExecutionPollIntervalMs,
} from "../../../Components/Runbook/RunbookDuration";
import CopyTextButton from "Common/UI/Components/CopyTextButton/CopyTextButton";
import TableEmptyValue from "Common/UI/Components/Table/TableEmptyValue";
import { formatReaderNumber } from "Common/Types/DateLanguage";

interface StatusVisual {
  label: string;
  // Tailwind background + text + ring classes for the badge
  badge: string;
  // Color for the timeline dot
  dot: string;
  // Optional icon to render inside the dot
  icon?: IconProp;
}

const EXEC_STATUS_VISUAL: Record<RunbookExecutionStatus, StatusVisual> = {
  [RunbookExecutionStatus.Scheduled]: {
    label: "Scheduled",
    badge: "bg-slate-50 text-slate-700 ring-slate-200",
    dot: "bg-slate-300",
  },
  [RunbookExecutionStatus.Running]: {
    label: "Running",
    badge: "bg-blue-50 text-blue-700 ring-blue-200",
    dot: "bg-blue-500",
  },
  [RunbookExecutionStatus.WaitingForManualStep]: {
    label: "Waiting for you",
    badge: "bg-amber-50 text-amber-700 ring-amber-200",
    dot: "bg-amber-500",
  },
  [RunbookExecutionStatus.Completed]: {
    label: "Completed",
    badge: "bg-emerald-50 text-emerald-700 ring-emerald-200",
    dot: "bg-emerald-500",
  },
  [RunbookExecutionStatus.Failed]: {
    label: "Failed",
    badge: "bg-rose-50 text-rose-700 ring-rose-200",
    dot: "bg-rose-500",
  },
  [RunbookExecutionStatus.Cancelled]: {
    label: "Cancelled",
    badge: "bg-gray-100 text-gray-700 ring-gray-200",
    dot: "bg-gray-400",
  },
};

const STEP_STATUS_VISUAL: Record<RunbookStepExecutionStatus, StatusVisual> = {
  [RunbookStepExecutionStatus.Pending]: {
    label: "Pending",
    badge: "bg-slate-50 text-slate-600 ring-slate-200",
    dot: "bg-slate-300",
  },
  [RunbookStepExecutionStatus.Running]: {
    label: "Running",
    badge: "bg-blue-50 text-blue-700 ring-blue-200",
    dot: "bg-blue-500",
    icon: IconProp.Spinner,
  },
  [RunbookStepExecutionStatus.WaitingForUser]: {
    label: "Waiting for you",
    badge: "bg-amber-50 text-amber-700 ring-amber-200",
    dot: "bg-amber-500",
  },
  [RunbookStepExecutionStatus.Completed]: {
    label: "Done",
    badge: "bg-emerald-50 text-emerald-700 ring-emerald-200",
    dot: "bg-emerald-500",
    icon: IconProp.Check,
  },
  [RunbookStepExecutionStatus.Skipped]: {
    label: "Skipped",
    badge: "bg-gray-100 text-gray-600 ring-gray-200",
    dot: "bg-gray-300",
    icon: IconProp.ChevronRight,
  },
  [RunbookStepExecutionStatus.Failed]: {
    label: "Failed",
    badge: "bg-rose-50 text-rose-700 ring-rose-200",
    dot: "bg-rose-500",
    icon: IconProp.Close,
  },
  [RunbookStepExecutionStatus.Cancelled]: {
    label: "Cancelled",
    badge: "bg-gray-100 text-gray-700 ring-gray-200",
    dot: "bg-gray-400",
    icon: IconProp.Close,
  },
};

const STEP_TYPE_ICON: Record<RunbookStepType, IconProp> = {
  [RunbookStepType.Manual]: IconProp.Check,
  [RunbookStepType.JavaScript]: IconProp.Code,
  [RunbookStepType.HttpRequest]: IconProp.Globe,
  [RunbookStepType.Bash]: IconProp.Terminal,
  [RunbookStepType.SSH]: IconProp.Terminal,
  [RunbookStepType.Kubernetes]: IconProp.Cube,
  [RunbookStepType.AI]: IconProp.Sparkles,
  // Composed by OneUptime AI only, never authored in a runbook; keeps the map total.
  [RunbookStepType.Kubectl]: IconProp.Cube,
  // Same: one command for an infrastructure resource's AI agent.
  [RunbookStepType.ResourceCommand]: IconProp.Server,
  // Same: one external MCP call proxied through a project Runner.
  [RunbookStepType.McpProxy]: IconProp.PuzzlePiece,
};

const STEP_TYPE_LABEL: Record<RunbookStepType, string> = {
  [RunbookStepType.Manual]: "Manual",
  [RunbookStepType.JavaScript]: "JavaScript",
  [RunbookStepType.HttpRequest]: "HTTP",
  [RunbookStepType.Bash]: "Bash",
  [RunbookStepType.SSH]: "SSH",
  // The kubectl script step, whose stored type kept its old name.
  [RunbookStepType.Kubernetes]: "kubectl",
  [RunbookStepType.AI]: "AI",
  [RunbookStepType.Kubectl]: "kubectl",
  [RunbookStepType.ResourceCommand]: "AI agent command",
  [RunbookStepType.McpProxy]: "MCP proxy",
};

function isTerminal(status?: RunbookExecutionStatus): boolean {
  return (
    status === RunbookExecutionStatus.Completed ||
    status === RunbookExecutionStatus.Failed ||
    status === RunbookExecutionStatus.Cancelled
  );
}

function StatusBadge({ visual }: { visual: StatusVisual }): ReactElement {
  return (
    <span
      className={`inline-flex items-center gap-1.5 rounded-full px-2.5 py-0.5 text-xs font-medium ring-1 ring-inset ${visual.badge}`}
    >
      <span
        className={`inline-block w-1.5 h-1.5 rounded-full ${visual.dot}`}
      ></span>
      {translateText(visual.label)}
    </span>
  );
}

function renderTrigger(
  execution: RunbookExecution,
  translator: Translator,
): ReactElement | null {
  // Its schedule, when it was due, or its webhook, and who called it.
  const unattended: UnattendedTriggerText | null = getUnattendedTriggerText(
    translator,
    execution,
  );

  if (unattended) {
    return (
      <div
        className="flex flex-wrap items-baseline gap-x-2 gap-y-1"
        data-testid="runbook-run-trigger"
        data-trigger={execution.triggerType}
      >
        <span className="text-xs font-medium uppercase tracking-wide text-gray-500">
          {unattended.label}
        </span>
        {unattended.details.map((line: string, index: number) => {
          return (
            <span
              key={index}
              className={
                index === 0 ? "text-sm text-gray-900" : "text-sm text-gray-500"
              }
            >
              {line}
            </span>
          );
        })}
      </div>
    );
  }

  if (execution.incident) {
    return (
      <div className="flex items-center gap-2">
        <span className="text-xs font-medium uppercase tracking-wide text-gray-500">
          {translateText("Incident")}
        </span>
        <span className="text-sm text-gray-900">
          <IncidentElement incident={execution.incident as Incident} />
        </span>
      </div>
    );
  }
  if (execution.alert) {
    return (
      <div className="flex items-center gap-2">
        <span className="text-xs font-medium uppercase tracking-wide text-gray-500">
          {translateText("Alert")}
        </span>
        <span className="text-sm text-gray-900">
          <AlertElement alert={execution.alert as Alert} />
        </span>
      </div>
    );
  }
  if (execution.scheduledMaintenance) {
    const sm: ScheduledMaintenance =
      execution.scheduledMaintenance as ScheduledMaintenance;
    return (
      <div className="flex items-center gap-2">
        <span className="text-xs font-medium uppercase tracking-wide text-gray-500">
          {translateText("Scheduled Maintenance")}
        </span>
        <span className="text-sm text-gray-900">
          {sm._id ? (
            <AppLink
              className="hover:underline"
              to={RouteUtil.populateRouteParams(
                RouteMap[PageMap.SCHEDULED_MAINTENANCE_VIEW] as Route,
                { modelId: new ObjectID(sm._id as string) },
              )}
            >
              <span>{sm.title || translateText("View")}</span>
            </AppLink>
          ) : (
            <span>{sm.title || <TableEmptyValue />}</span>
          )}
        </span>
      </div>
    );
  }
  if (execution.triggeredByUser) {
    return (
      <div className="flex items-center gap-2">
        <span className="text-xs font-medium uppercase tracking-wide text-gray-500">
          {translateText("Manual run by")}
        </span>
        <span className="text-sm text-gray-900">
          <UserElement user={execution.triggeredByUser as User} />
        </span>
      </div>
    );
  }
  return null;
}

const ExecutionView: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const translator: Translator = useTranslator();
  const params: Readonly<Record<string, string | undefined>> = useParams();
  const navigate: ReturnType<typeof useNavigate> = useNavigate();
  const executionId: ObjectID = new ObjectID(params["subModelId"] || "");

  const [execution, setExecution] = useState<RunbookExecution | null>(null);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [error, setError] = useState<string>("");
  /*
   * What failed, in the reader's words, said first in the Error dialog when
   * nobody explained the failure: its title, "Error", names nothing (#7680).
   */
  const [errorWhatFailed, setErrorWhatFailed] = useState<string>("");
  const [actionInFlight, setActionInFlight] = useState<boolean>(false);
  const [isRefreshing, setIsRefreshing] = useState<boolean>(false);
  const [lastRefreshedAt, setLastRefreshedAt] = useState<Date | null>(null);
  // The people who approved and completed steps, by their ids, lower-cased.
  const [stepUsers, setStepUsers] = useState<Map<string, User>>(new Map());
  // The ids already looked up, found or not: each is asked for once.
  const askedStepUserIds: React.MutableRefObject<Set<string>> = useRef<
    Set<string>
  >(new Set<string>());
  const isRefreshingRef: React.MutableRefObject<boolean> =
    useRef<boolean>(false);

  const getStepUser: (userId: string) => User | undefined = (
    userId: string,
  ): User | undefined => {
    return stepUsers.get(userId.toLowerCase());
  };

  /*
   * Who approved and who completed each step, named through their
   * memberships of the project (ProjectUser.readProjectUsersByIds, #13790).
   * Read from the User model, they were refused for all but a master admin
   * - a User is readable only by that user - and every step showed the
   * start of an id in place of the person. Someone no longer in the
   * project is named by nobody, and keeps the id.
   */
  const loadStepUsers: (
    steps: RunbookStepExecutionState[],
  ) => Promise<void> = async (
    steps: RunbookStepExecutionState[],
  ): Promise<void> => {
    const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

    if (!projectId) {
      return;
    }

    const userIdsToFetch: Set<string> = new Set();
    for (const s of steps) {
      if (s.completedByUserId) {
        userIdsToFetch.add(s.completedByUserId.toLowerCase());
      }
      if (s.approvedByUserId) {
        userIdsToFetch.add(s.approvedByUserId.toLowerCase());
      }
    }
    const idsToFetch: string[] = Array.from(userIdsToFetch).filter(
      (id: string) => {
        return !askedStepUserIds.current.has(id);
      },
    );
    if (idsToFetch.length === 0) {
      return;
    }
    try {
      const users: Array<User> = await ProjectUser.readProjectUsersByIds({
        projectId: projectId,
        userIds: idsToFetch,
      });

      for (const id of idsToFetch) {
        askedStepUserIds.current.add(id);
      }

      setStepUsers((prev: Map<string, User>) => {
        const next: Map<string, User> = new Map(prev);
        for (const u of users) {
          const id: string = u._id?.toString().toLowerCase() || "";

          if (id) {
            next.set(id, u);
          }
        }
        return next;
      });
    } catch {
      // non-fatal: completed-by display will fall back to user ID
    }
  };

  const load: () => Promise<RunbookExecution | null> =
    async (): Promise<RunbookExecution | null> => {
      isRefreshingRef.current = true;
      setIsRefreshing(true);
      try {
        const exec: RunbookExecution | null =
          await ModelAPI.getItem<RunbookExecution>({
            modelType: RunbookExecution,
            id: executionId,
            select: {
              _id: true,
              runbookId: true,
              runbookNameSnapshot: true,
              status: true,
              stepExecutions: true,
              startedAt: true,
              completedAt: true,
              failureReason: true,
              requeueCount: true,
              lastRequeuedAt: true,
              createdAt: true,
              incident: { _id: true, title: true },
              alert: { _id: true, title: true },
              scheduledMaintenance: { _id: true, title: true },
              triggeredByUser: {
                _id: true,
                name: true,
                email: true,
                profilePictureId: true,
              },
              ...RUNBOOK_EXECUTION_TRIGGER_SELECT,
              inputs: true,
            },
            requestOptions: {},
          });
        setExecution(exec);
        setLastRefreshedAt(new Date());
        if (exec) {
          const steps: RunbookStepExecutionState[] =
            (exec.stepExecutions as unknown as RunbookStepExecutionState[]) ||
            [];
          void loadStepUsers(steps);
        }
        return exec;
      } catch (err) {
        setErrorWhatFailed(getLoadWhatFailed(translator, "Runbook Execution"));
        setError(API.getFriendlyMessage(err));
        return null;
      } finally {
        isRefreshingRef.current = false;
        setIsRefreshing(false);
      }
    };

  const loadRef: React.MutableRefObject<
    () => Promise<RunbookExecution | null>
  > = useRef(load);
  loadRef.current = load;

  useAsyncEffect(async () => {
    await load();
    setIsLoading(false);
  }, []);

  /*
   * Adaptive polling while the execution is still active: every 2 seconds
   * while it is Running or Scheduled, every 15 while it waits for a manual
   * step, and not at all once it is done. Paused while the tab is hidden
   * (#12692): one read on coming back once an interval has passed, and none
   * on top of a read still out - this page's own Refresh and step actions
   * included.
   */
  const activePollIntervalMs: number | null = execution
    ? getExecutionPollIntervalMs(execution.status as RunbookExecutionStatus)
    : null;

  useVisibilityAwareInterval(async (): Promise<void> => {
    if (isRefreshingRef.current) {
      return;
    }

    await loadRef.current();
  }, activePollIntervalMs);

  // What failed, as the button the person pressed names it (#7680).
  const failedAs: (actionTitle: string) => string = (
    actionTitle: string,
  ): string => {
    return (
      getDialogWhatFailed(
        translator,
        translator.translateText(actionTitle) || actionTitle,
      ) || ""
    );
  };

  const completeStep: (
    stepId: string,
    actionTitle: string,
  ) => Promise<void> = async (
    stepId: string,
    actionTitle: string,
  ): Promise<void> => {
    setActionInFlight(true);
    try {
      const result: HTTPErrorResponse | HTTPResponse<JSONObject> =
        await API.post<JSONObject>({
          url: URL.fromString(RUNBOOK_URL.toString()).addRoute(
            `/execution/${executionId.toString()}/step/${stepId}/complete`,
          ),
          data: {},
          headers: ModelAPI.getCommonHeaders({}),
        });
      if (result instanceof HTTPErrorResponse) {
        throw result;
      }
      await load();
    } catch (err) {
      setErrorWhatFailed(failedAs(actionTitle));
      setError(API.getFriendlyMessage(err));
    } finally {
      setActionInFlight(false);
    }
  };

  const skipStep: (stepId: string) => Promise<void> = async (
    stepId: string,
  ): Promise<void> => {
    setActionInFlight(true);
    try {
      const result: HTTPErrorResponse | HTTPResponse<JSONObject> =
        await API.post<JSONObject>({
          url: URL.fromString(RUNBOOK_URL.toString()).addRoute(
            `/execution/${executionId.toString()}/step/${stepId}/skip`,
          ),
          data: {},
          headers: ModelAPI.getCommonHeaders({}),
        });
      if (result instanceof HTTPErrorResponse) {
        throw result;
      }
      await load();
    } catch (err) {
      setErrorWhatFailed(failedAs("Skip"));
      setError(API.getFriendlyMessage(err));
    } finally {
      setActionInFlight(false);
    }
  };

  const cancel: () => Promise<void> = async (): Promise<void> => {
    setActionInFlight(true);
    try {
      const result: HTTPErrorResponse | HTTPResponse<JSONObject> =
        await API.post<JSONObject>({
          url: URL.fromString(RUNBOOK_URL.toString()).addRoute(
            `/execution/${executionId.toString()}/cancel`,
          ),
          data: {},
          headers: ModelAPI.getCommonHeaders({}),
        });
      if (result instanceof HTTPErrorResponse) {
        throw result;
      }
      await load();
    } catch (err) {
      setErrorWhatFailed(failedAs("Cancel Execution"));
      setError(API.getFriendlyMessage(err));
    } finally {
      setActionInFlight(false);
    }
  };

  const rerun: () => Promise<void> = async (): Promise<void> => {
    if (!execution?.runbookId) {
      return;
    }
    setActionInFlight(true);
    try {
      const result: HTTPErrorResponse | HTTPResponse<JSONObject> =
        await API.post<JSONObject>({
          url: URL.fromString(RUNBOOK_URL.toString()).addRoute(
            `/run/${(execution.runbookId as ObjectID).toString()}`,
          ),
          data: {},
          headers: ModelAPI.getCommonHeaders({}),
        });
      if (result instanceof HTTPErrorResponse) {
        throw result;
      }
      const newExecutionId: string | undefined = (
        result.data as JSONObject | undefined
      )?.["runbookExecutionId"] as string | undefined;
      if (newExecutionId) {
        navigate(
          RouteUtil.populateRouteParams(
            RouteMap[PageMap.RUNBOOK_VIEW_EXECUTION] as Route,
            {
              modelId: execution.runbookId as ObjectID,
              subModelId: new ObjectID(newExecutionId),
            },
          ).toString(),
        );
      } else {
        await load();
      }
    } catch (err) {
      setErrorWhatFailed(failedAs("Run Again"));
      setError(API.getFriendlyMessage(err));
    } finally {
      setActionInFlight(false);
    }
  };

  const refresh: () => Promise<void> = async (): Promise<void> => {
    await load();
  };

  if (isLoading) {
    return <PageSkeleton />;
  }

  if (!execution) {
    return (
      <Card title="Runbook Execution" description="Not found.">
        <p className="text-sm text-gray-500">
          {translator.translateText(
            "This runbook execution could not be loaded. It may have been deleted.",
          )}
        </p>
      </Card>
    );
  }

  const steps: RunbookStepExecutionState[] =
    (execution.stepExecutions as unknown as RunbookStepExecutionState[]) || [];
  const execStatus: RunbookExecutionStatus =
    (execution.status as RunbookExecutionStatus) ||
    RunbookExecutionStatus.Scheduled;
  const execVisual: StatusVisual = EXEC_STATUS_VISUAL[execStatus];
  const canCancel: boolean = !isTerminal(execStatus);

  const totalSteps: number = steps.length;
  const completedSteps: number = steps.filter(
    (s: RunbookStepExecutionState) => {
      return (
        s.status === RunbookStepExecutionStatus.Completed ||
        s.status === RunbookStepExecutionStatus.Skipped
      );
    },
  ).length;
  const canRerun: boolean =
    isTerminal(execStatus) && Boolean(execution.runbookId);

  const pollIntervalMs: number | null = getExecutionPollIntervalMs(execStatus);
  const pollSeconds: number = pollIntervalMs
    ? Math.round(pollIntervalMs / 1000)
    : 0;
  const totalDurationMs: number | null =
    execution.completedAt && execution.startedAt
      ? getDurationBetweenMs(execution.startedAt, execution.completedAt)
      : null;
  const totalDurationText: string | null =
    totalDurationMs !== null
      ? formatRunbookDuration(translator, totalDurationMs)
      : null;

  /*
   * The step the run waits on, and why: the card names it - the step a
   * person ticks off, the step that runs once someone approves it, or (in
   * a run started before approvals moved) the step that ran and waits.
   */
  const awaitingStep: RunbookStepExecutionState | undefined =
    getStepAwaitingUser({
      executionStatus: execStatus,
      stepExecutions: steps,
    });
  const awaitingWait: RunbookStepWait | undefined =
    getRunbookStepWait(awaitingStep);

  // Before the person who approved a step that waited for approval.
  const approvedByLabel: string | undefined =
    translator.translateText(APPROVED_BY_LABEL);

  const cardDescription: string =
    awaitingStep && awaitingWait
      ? translator.translateTemplate(getRunWaitingTemplate(awaitingWait), {
          title: awaitingStep.step.title || "",
        })
      : execStatus === RunbookExecutionStatus.WaitingForManualStep
        ? "Waiting on a manual step. Tick it off below to continue."
        : execStatus === RunbookExecutionStatus.Running
          ? translator.translateTemplate(
              "Steps are running. This page refreshes every {{seconds}} seconds — or hit Refresh now.",
              { seconds: pollSeconds },
            )
          : execStatus === RunbookExecutionStatus.Completed
            ? "All steps completed successfully."
            : execStatus === RunbookExecutionStatus.Failed
              ? "A step failed and stopped the run. Review the error below, then re-run the runbook when you've fixed it."
              : execStatus === RunbookExecutionStatus.Cancelled
                ? "This execution was cancelled."
                : execution.startedAt
                  ? "Continuing — queued to pick up where it paused."
                  : "Scheduled — waiting to start.";

  const cardButtons: Array<CardButtonSchema> = [];

  if (canRerun) {
    cardButtons.push({
      title: "Run Again",
      buttonStyle: ButtonStyleType.PRIMARY,
      icon: IconProp.Play,
      onClick: () => {
        void rerun();
      },
      disabled: actionInFlight,
    });
  }

  cardButtons.push({
    title: isRefreshing ? "Refreshing..." : "Refresh",
    buttonStyle: ButtonStyleType.OUTLINE,
    icon: IconProp.Refresh,
    onClick: () => {
      void refresh();
    },
    disabled: actionInFlight || isRefreshing,
  });

  if (canCancel) {
    cardButtons.push({
      title: "Cancel Execution",
      buttonStyle: ButtonStyleType.DANGER_OUTLINE,
      icon: IconProp.Close,
      onClick: () => {
        void cancel();
      },
      disabled: actionInFlight,
    });
  }

  return (
    <Fragment>
      {/*
       * Stacked: the run's name and its buttons share the first line, and
       * what the run waits on runs under both, across the card - beside two
       * buttons in the narrower card a tablet or the side menu leaves, it was
       * squeezed into a column a word wide.
       */}
      <Card
        title={execution.runbookNameSnapshot || "Runbook Execution"}
        description={cardDescription}
        buttons={cardButtons}
        headerLayout="stacked"
      >
        <>
          {/*
           * Four tiles across where the card is wide enough for a date on
           * one line, two by two below that, and one above another on a
           * phone, where two side by side cut a status or a date in pieces.
           */}
          <div
            className="grid grid-cols-1 sm:grid-cols-2 xl:grid-cols-4 gap-4 mb-6"
            data-testid="runbook-execution-tiles"
          >
            <div className="rounded-lg border border-gray-200 bg-white px-4 py-3">
              <div className="text-xs uppercase tracking-wide text-gray-500 mb-1">
                {translator.translateText("Status")}
              </div>
              <StatusBadge visual={execVisual} />
            </div>
            <div className="rounded-lg border border-gray-200 bg-white px-4 py-3">
              <div className="text-xs uppercase tracking-wide text-gray-500 mb-1">
                {translator.translateText("Progress")}
              </div>
              <div className="text-sm font-medium text-gray-900">
                {translator.translatePlural(
                  {
                    one: "{{completed}} of {{count}} step",
                    other: "{{completed}} of {{count}} steps",
                  },
                  totalSteps,
                  { completed: formatReaderNumber(completedSteps) },
                )}
              </div>
              {totalSteps > 0 && (
                <div className="mt-2 h-1.5 w-full bg-gray-100 rounded-full overflow-hidden">
                  <div
                    className="h-full bg-indigo-500 transition-all"
                    style={{
                      width: `${(completedSteps / totalSteps) * 100}%`,
                    }}
                  ></div>
                </div>
              )}
            </div>
            <div className="rounded-lg border border-gray-200 bg-white px-4 py-3">
              <div className="text-xs uppercase tracking-wide text-gray-500 mb-1">
                {translator.translateText("Started")}
              </div>
              <div className="text-sm text-gray-900">
                {execution.startedAt ? (
                  OneUptimeDate.getDateAsLocalFormattedString(
                    execution.startedAt,
                  )
                ) : (
                  <TableEmptyValue />
                )}
              </div>
            </div>
            <div className="rounded-lg border border-gray-200 bg-white px-4 py-3">
              <div className="text-xs uppercase tracking-wide text-gray-500 mb-1">
                {execution.completedAt
                  ? translator.translateText("Completed")
                  : translator.translateText("Elapsed")}
              </div>
              <div className="text-sm text-gray-900">
                {/*
                 * Until it ends, how long the run has been going, counting
                 * up - a run that waits for a person included, where
                 * "Running..." was not even true.
                 */}
                {execution.completedAt ? (
                  <div>
                    <div>
                      {OneUptimeDate.getDateAsLocalFormattedString(
                        execution.completedAt,
                      )}
                    </div>
                    {totalDurationText && (
                      <div
                        className="mt-1.5"
                        data-testid="runbook-execution-total-duration"
                      >
                        <Pill
                          text={translator.translateTemplate(
                            "Duration: {{duration}}",
                            { duration: totalDurationText },
                          )}
                          isUserContent={true}
                          tone={PillTone.Neutral}
                          icon={IconProp.Clock}
                          isDotHidden={true}
                        />
                      </div>
                    )}
                  </div>
                ) : (
                  <RunbookRunElapsed
                    startedAt={execution.startedAt}
                    isFinished={isTerminal(execStatus)}
                  />
                )}
              </div>
            </div>
          </div>

          {(() => {
            const trigger: ReactElement | null = renderTrigger(
              execution,
              translator,
            );
            if (!trigger) {
              return null;
            }
            return (
              <div className="rounded-lg border border-gray-200 bg-white px-4 py-3 mb-6">
                <div className="text-xs uppercase tracking-wide text-gray-500 mb-2">
                  {translator.translateText("Triggered by")}
                </div>
                {trigger}
              </div>
            );
          })()}

          {(() => {
            const inputs: JSONObject | null = getRunInputs(execution);

            return inputs ? (
              <RunbookRunInputs
                inputs={inputs}
                triggerType={execution.triggerType}
              />
            ) : null;
          })()}

          {/*
           * Its job in the queue was lost before a worker took it, and
           * OneUptime queued it again (#12934): why it started late.
           */}
          {execution.requeueCount && execution.lastRequeuedAt ? (
            <div
              className="rounded-lg bg-amber-50 border border-amber-200 text-amber-800 text-sm px-4 py-3 mb-6 flex items-start gap-3"
              data-testid="runbook-execution-requeued"
            >
              <Icon
                icon={IconProp.Refresh}
                size={SizeProp.Regular}
                className="text-amber-500 mt-0.5 shrink-0"
              />
              <div>
                <div className="font-medium">
                  {translator.translateText("Queued again")}
                </div>
                <div className="mt-0.5 text-amber-700 leading-relaxed">
                  {translator.translatePlural(
                    {
                      one: "This run's job in OneUptime's queue was lost before a worker took it, for example because the queue's server restarted, so OneUptime queued the run again at {{time}}.",
                      other:
                        "This run's job in OneUptime's queue was lost {{count}} times before a worker took it, for example because the queue's server restarted, so OneUptime queued the run again each time, the last at {{time}}.",
                    },
                    execution.requeueCount,
                    {
                      time: OneUptimeDate.getDateAsLocalFormattedString(
                        execution.lastRequeuedAt,
                      ),
                    },
                  )}
                </div>
              </div>
            </div>
          ) : null}

          {execution.failureReason ? (
            <div className="rounded-lg bg-rose-50 border border-rose-200 text-rose-800 text-sm px-4 py-3 mb-6 flex items-start gap-3">
              <Icon
                icon={IconProp.Alert}
                size={SizeProp.Regular}
                className="text-rose-500 mt-0.5 shrink-0"
              />
              <div>
                <div className="font-medium">
                  {translator.translateText("Run failed")}
                </div>
                <div className="mt-0.5 text-rose-700 whitespace-pre-wrap leading-relaxed">
                  {execution.failureReason}
                </div>
              </div>
            </div>
          ) : null}

          {!isTerminal(execStatus) && (
            <div
              className="text-xs text-gray-500 mb-4 flex items-center gap-2"
              data-testid="runbook-execution-live-status"
            >
              <span
                className={`inline-block w-1.5 h-1.5 rounded-full ${
                  isRefreshing ? "bg-blue-500 animate-pulse" : "bg-gray-300"
                }`}
              ></span>
              {isRefreshing
                ? translator.translateText("Refreshing now...")
                : lastRefreshedAt
                  ? translator.translateTemplate(
                      "Live — last refreshed {{time}}. Auto-refreshing every {{seconds}} seconds.",
                      {
                        time: OneUptimeDate.getDateAsLocalFormattedString(
                          lastRefreshedAt,
                        ),
                        seconds: pollSeconds,
                      },
                    )
                  : translator.translateTemplate(
                      "Live — auto-refreshing every {{seconds}} seconds.",
                      { seconds: pollSeconds },
                    )}
            </div>
          )}

          {steps.length === 0 ? (
            <p className="text-sm text-gray-500">
              {translator.translateText(
                "This runbook had no steps when it ran.",
              )}
            </p>
          ) : (
            <div className="relative">
              {/*
               * Vertical timeline line, through the middle of the dots: on a
               * phone the dots and the cards sit closer to the edge, so a
               * step's card - and the buttons that move the run on - has
               * the width a long label needs ("Genehmigen und ausführen").
               */}
              <div
                aria-hidden="true"
                className="absolute left-[21.5px] top-2 bottom-2 w-px bg-gray-200 max-sm:left-[13.5px]"
                data-testid="runbook-execution-timeline-line"
              ></div>

              <ul className="space-y-3">
                {steps.map(
                  (stepExec: RunbookStepExecutionState, idx: number) => {
                    /*
                     * Why the run waits on this step, if it does: a Manual
                     * step is "Waiting for you", a step that asks for
                     * approval "Waiting for approval" - before it runs, or
                     * (a run started before approvals moved) after it ran.
                     */
                    const wait: RunbookStepWait | undefined =
                      getRunbookStepWait(stepExec);
                    const stepVisual: StatusVisual = wait
                      ? {
                          ...STEP_STATUS_VISUAL[stepExec.status],
                          label: getWaitingStepStatusLabel(wait),
                        }
                      : STEP_STATUS_VISUAL[stepExec.status];
                    const isWaiting: boolean = wait !== undefined;
                    /*
                     * Offer only what the API accepts: completing the step
                     * the run is paused on, skipping it, or skipping a later
                     * automated step ahead of time while the run is paused.
                     */
                    const canComplete: boolean = decideRunbookStepAction({
                      action: RunbookStepAction.Complete,
                      executionStatus: execStatus,
                      stepExecutions: steps,
                      stepId: stepExec.step.id,
                    }).allowed;
                    const canSkip: boolean = decideRunbookStepAction({
                      action: RunbookStepAction.Skip,
                      executionStatus: execStatus,
                      stepExecutions: steps,
                      stepId: stepExec.step.id,
                    }).allowed;
                    /*
                     * What moves the run on from the step it waits on: Mark
                     * complete, Approve and run, or Approve & continue.
                     */
                    const waitingStepButtonTitle: string =
                      getWaitingStepButtonTitle(wait || RunbookStepWait.Manual);
                    const stepDurationMs: number | null = getDurationBetweenMs(
                      stepExec.startedAt,
                      stepExec.completedAt,
                    );
                    const stepDurationText: string | null =
                      stepDurationMs !== null
                        ? formatRunbookDuration(translator, stepDurationMs)
                        : null;
                    return (
                      <li
                        key={stepExec.step.id}
                        className="relative pl-12 max-sm:pl-9"
                      >
                        {/* Timeline dot */}
                        <div
                          className="absolute left-2.5 top-3 z-10 max-sm:left-0.5"
                          data-testid={`runbook-execution-step-${idx}-dot`}
                        >
                          <span
                            className={`flex h-6 w-6 items-center justify-center rounded-full ${stepVisual.dot} text-white shadow ring-4 ring-white`}
                          >
                            {stepVisual.icon ? (
                              <Icon
                                icon={stepVisual.icon}
                                size={SizeProp.Smaller}
                                className="text-white"
                              />
                            ) : (
                              <span className="text-xs font-semibold">
                                {idx + 1}
                              </span>
                            )}
                          </span>
                        </div>

                        <div
                          className={`rounded-xl border bg-white px-5 py-4 shadow-sm transition max-sm:px-4 ${
                            isWaiting
                              ? "border-amber-300 ring-1 ring-amber-100"
                              : "border-gray-200"
                          }`}
                        >
                          {/*
                           * The step, and the buttons that move the run on:
                           * beside its words where the card has room for
                           * both, and under them, at the card's right edge,
                           * where it has not - decided by the card's own
                           * width, not the screen's, so a narrow card (a
                           * tablet, the side menu open, a long label in the
                           * reader's language) never squeezes the words into
                           * a column a word wide. The words keep at least
                           * 16rem; the buttons wrap under them first.
                           */}
                          <div className="flex flex-wrap items-start gap-3">
                            <div
                              className="min-w-0 grow basis-64"
                              data-testid={`runbook-execution-step-${idx}-words`}
                            >
                              <div className="flex flex-wrap items-center gap-2 mb-1">
                                <span className="text-xs text-gray-500 font-medium">
                                  {translator.translateTemplate(
                                    "Step {{number}}",
                                    { number: idx + 1 },
                                  )}
                                </span>
                                <Pill
                                  text={STEP_TYPE_LABEL[stepExec.step.type]}
                                  tone={PillTone.Neutral}
                                  icon={STEP_TYPE_ICON[stepExec.step.type]}
                                />
                                <StatusBadge visual={stepVisual} />
                                {stepDurationText && (
                                  <Pill
                                    text={stepDurationText}
                                    isUserContent={true}
                                    tone={PillTone.Neutral}
                                    icon={IconProp.Clock}
                                    isDotHidden={true}
                                    dataTestId={`runbook-execution-step-${idx}-duration`}
                                  />
                                )}
                              </div>
                              <h3 className="text-sm font-semibold text-gray-900">
                                {stepExec.step.title}
                              </h3>
                              {stepExec.step.description && (
                                <div className="text-sm text-gray-600 mt-1 leading-relaxed prose prose-sm max-w-none">
                                  <MarkdownViewer
                                    text={stepExec.step.description}
                                  />
                                </div>
                              )}
                              {wait === RunbookStepWait.ApprovalToRun && (
                                // A div: the icon draws a div of its own.
                                <div
                                  className="mt-2 flex items-center gap-1.5 text-sm text-amber-800"
                                  data-testid={`runbook-execution-step-${idx}-approve-to-run`}
                                >
                                  <Icon
                                    icon={IconProp.Lock}
                                    size={SizeProp.Smaller}
                                    className="h-3.5 w-3.5 shrink-0 text-amber-600"
                                  />
                                  <span>
                                    {translator.translateText(
                                      APPROVE_TO_RUN_NOTE,
                                    )}
                                  </span>
                                </div>
                              )}
                              {/*
                               * When the step ran, and who approved it or
                               * ticked it off - with its words, so where the
                               * buttons wrap under the words they come last,
                               * after everything there is to read.
                               */}
                              {(stepExec.startedAt ||
                                stepExec.completedAt ||
                                stepExec.completedByUserId ||
                                stepExec.approvedByUserId) && (
                                <div className="flex flex-wrap gap-x-4 gap-y-1 text-xs text-gray-500 mt-2 items-center">
                                  {/*
                                   * Who approved a step that asked for approval
                                   * before it ran, first: it is why the step ran.
                                   */}
                                  {stepExec.approvedByUserId && (
                                    <span
                                      className="inline-flex items-center gap-1"
                                      data-testid={`runbook-execution-step-${idx}-approved-by`}
                                    >
                                      {/* Kept on one line beside the person, as a phone narrows it. */}
                                      <span className="whitespace-nowrap">
                                        {approvedByLabel}
                                      </span>
                                      {getStepUser(
                                        stepExec.approvedByUserId,
                                      ) ? (
                                        <UserElement
                                          user={
                                            getStepUser(
                                              stepExec.approvedByUserId,
                                            ) as User
                                          }
                                        />
                                      ) : (
                                        <span className="font-mono text-gray-500">
                                          {stepExec.approvedByUserId.slice(
                                            0,
                                            8,
                                          )}
                                        </span>
                                      )}
                                    </span>
                                  )}
                                  {stepExec.startedAt && (
                                    <span>
                                      {translator.translateTemplate(
                                        "Started {{date}}",
                                        {
                                          date: OneUptimeDate.getDateAsLocalFormattedString(
                                            new Date(stepExec.startedAt),
                                          ),
                                        },
                                      )}
                                    </span>
                                  )}
                                  {stepExec.completedAt && (
                                    <span>
                                      {translator.translateTemplate(
                                        "Finished {{date}}",
                                        {
                                          date: OneUptimeDate.getDateAsLocalFormattedString(
                                            new Date(stepExec.completedAt),
                                          ),
                                        },
                                      )}
                                    </span>
                                  )}
                                  {stepExec.completedByUserId &&
                                    (stepExec.status ===
                                      RunbookStepExecutionStatus.Completed ||
                                      stepExec.status ===
                                        RunbookStepExecutionStatus.Skipped) && (
                                      <span className="inline-flex items-center gap-1">
                                        <span className="whitespace-nowrap">
                                          {stepExec.status ===
                                          RunbookStepExecutionStatus.Skipped
                                            ? translator.translateText(
                                                "Skipped by",
                                              )
                                            : translator.translateText(
                                                "Completed by",
                                              )}
                                        </span>
                                        {getStepUser(
                                          stepExec.completedByUserId,
                                        ) ? (
                                          <UserElement
                                            user={
                                              getStepUser(
                                                stepExec.completedByUserId,
                                              ) as User
                                            }
                                          />
                                        ) : (
                                          <span className="font-mono text-gray-500">
                                            {stepExec.completedByUserId.slice(
                                              0,
                                              8,
                                            )}
                                          </span>
                                        )}
                                      </span>
                                    )}
                                </div>
                              )}
                            </div>
                            {/*
                             * On a phone the waiting step's buttons take the
                             * card's width, as a dialog's do: the one that
                             * moves the run on fills a line of its own, and
                             * Skip sits centred under it - so however long
                             * their words are in the reader's language, they
                             * stay inside the card. A later step's lone Skip
                             * keeps to the card's right edge. This row
                             * stretches them, as a dialog's footer does
                             * (ModalFooter): a Button has no width of its
                             * own (BOXED_BUTTON_CLASS_NAME, #9128), and its
                             * words are the card's own size at every width.
                             */}
                            <div
                              className="ml-auto flex flex-wrap items-center justify-end gap-2 empty:hidden max-sm:w-full"
                              data-testid={`runbook-execution-step-${idx}-actions`}
                            >
                              {canComplete && (
                                <Button
                                  title={waitingStepButtonTitle}
                                  buttonStyle={ButtonStyleType.PRIMARY}
                                  buttonSize={ButtonSize.Small}
                                  icon={IconProp.Check}
                                  // Full width on a phone, its own beside the step.
                                  className="max-sm:w-full"
                                  onClick={() => {
                                    void completeStep(
                                      stepExec.step.id,
                                      waitingStepButtonTitle,
                                    );
                                  }}
                                  disabled={actionInFlight}
                                />
                              )}
                              {canSkip && (
                                <Button
                                  title="Skip"
                                  buttonStyle={ButtonStyleType.OUTLINE}
                                  buttonSize={ButtonSize.Small}
                                  icon={IconProp.ChevronRight}
                                  className={
                                    canComplete ? "max-sm:w-full" : undefined
                                  }
                                  onClick={() => {
                                    void skipStep(stepExec.step.id);
                                  }}
                                  disabled={actionInFlight}
                                />
                              )}
                            </div>
                          </div>

                          {stepExec.errorMessage && (
                            <div className="mt-3 rounded-md bg-rose-50 border border-rose-200 text-rose-800 px-3 py-2 text-xs flex items-start gap-2">
                              <Icon
                                icon={IconProp.Alert}
                                size={SizeProp.Smaller}
                                className="text-rose-500 mt-0.5 shrink-0"
                              />
                              <div>
                                <div className="font-medium">
                                  {translator.translateText("Step failed")}
                                </div>
                                <div className="mt-0.5 whitespace-pre-wrap leading-relaxed">
                                  {stepExec.errorMessage}
                                </div>
                              </div>
                            </div>
                          )}

                          {stepExec.output && (
                            <details
                              className="mt-3 group"
                              open={
                                stepExec.status ===
                                  RunbookStepExecutionStatus.Failed ||
                                stepExec.status ===
                                  RunbookStepExecutionStatus.Running
                              }
                            >
                              <summary className="cursor-pointer text-xs font-medium text-gray-600 hover:text-gray-800 select-none flex items-center gap-1.5">
                                <Icon
                                  icon={
                                    stepExec.step.type === RunbookStepType.AI
                                      ? IconProp.Sparkles
                                      : IconProp.Terminal
                                  }
                                  size={SizeProp.Smaller}
                                  className="text-gray-500"
                                />
                                <span className="group-open:hidden">
                                  {stepExec.step.type === RunbookStepType.AI
                                    ? translator.translateText(
                                        "Show AI response",
                                      )
                                    : translator.translateText(
                                        "Show output / logs",
                                      )}
                                </span>
                                <span className="inline [details:not([open])>summary>&]:hidden">
                                  {stepExec.step.type === RunbookStepType.AI
                                    ? translator.translateText(
                                        "Hide AI response",
                                      )
                                    : translator.translateText(
                                        "Hide output / logs",
                                      )}
                                </span>
                              </summary>
                              {stepExec.step.type === RunbookStepType.AI ? (
                                <div className="mt-2 rounded-md border border-violet-100 bg-violet-50/50 overflow-hidden">
                                  <div className="flex items-center justify-between gap-2 border-b border-violet-100 px-3 py-1.5">
                                    <span className="text-xs font-medium text-violet-700">
                                      {translator.translateText("AI response")}
                                    </span>
                                    <CopyTextButton
                                      textToBeCopied={stepExec.output}
                                      size="xs"
                                      variant="soft"
                                      label="Copy"
                                      title="Copy AI response"
                                      dataTestId={`runbook-execution-step-${idx}-copy-output`}
                                    />
                                  </div>
                                  <div className="text-sm px-4 py-3 overflow-auto max-h-96 prose prose-sm max-w-none">
                                    {/*
                                     * The model wrote this from incident text and
                                     * earlier step output — untrusted input. safeMode
                                     * defuses injected links and zero-click images.
                                     */}
                                    <MarkdownViewer
                                      text={stepExec.output}
                                      safeMode={true}
                                    />
                                  </div>
                                </div>
                              ) : (
                                <div className="mt-2 rounded-md bg-gray-900 overflow-hidden">
                                  <div className="flex items-center justify-between gap-2 border-b border-gray-800 bg-gray-900 px-3 py-1.5">
                                    <span className="text-xs font-medium text-gray-200">
                                      {translator.translateText("Output")}
                                    </span>
                                    <CopyTextButton
                                      textToBeCopied={stepExec.output}
                                      size="xs"
                                      variant="ghost"
                                      className="border-gray-700 text-gray-200 hover:bg-gray-800 hover:text-white"
                                      label="Copy"
                                      title="Copy output"
                                      dataTestId={`runbook-execution-step-${idx}-copy-output`}
                                    />
                                  </div>
                                  <pre className="text-xs text-gray-100 px-3 py-2 overflow-auto whitespace-pre-wrap max-h-72 font-mono">
                                    {stepExec.output}
                                  </pre>
                                </div>
                              )}
                            </details>
                          )}
                        </div>
                      </li>
                    );
                  },
                )}
              </ul>
            </div>
          )}
        </>
      </Card>

      {error && (
        <ConfirmModal
          title="Error"
          description={error}
          errorWhatFailed={errorWhatFailed || undefined}
          submitButtonText="Close"
          submitButtonType={ButtonStyleType.NORMAL}
          onSubmit={() => {
            setError("");
          }}
        />
      )}
    </Fragment>
  );
};

export default ExecutionView;
