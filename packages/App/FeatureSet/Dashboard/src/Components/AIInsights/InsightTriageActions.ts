import AIInsight from "Common/Models/DatabaseModels/AIInsight";
import AIInsightHumanVerdict from "Common/Types/AI/AIInsightHumanVerdict";
import AIInsightStatus, {
  AIInsightStatusHelper,
} from "Common/Types/AI/AIInsightStatus";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import { JSONObject } from "Common/Types/JSON";
import {
  BULK_ACTION_CONCURRENCY,
  BULK_ITEM_CHANGED,
  BulkActionRunResult,
  BulkItemOutcome,
  bulkItemUnchanged,
  runBulkAction,
} from "Common/UI/Components/BulkUpdate/BulkActionRunner";
import { ProgressInfo } from "Common/UI/Components/BulkUpdate/BulkUpdateForm";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";

export type InsightQuickTriageAction = "confirm" | "dismiss" | "resolve";

export type InsightBulkTriageAction = "dismiss" | "resolve";

export interface InsightTriageSnapshot {
  insightId: string;
  status: AIInsightStatus | undefined;
  humanVerdict: AIInsightHumanVerdict | undefined;
}

const ACTION_ROUTES: Record<InsightQuickTriageAction | "reopen", string> = {
  confirm: "/ai-insight/verdict",
  dismiss: "/ai-insight/verdict",
  resolve: "/ai-insight/resolve",
  reopen: "/ai-insight/reopen",
};

export function canConfirmInsight(insight: AIInsight): boolean {
  return (
    insight.humanVerdict !== AIInsightHumanVerdict.Confirmed ||
    insight.status === AIInsightStatus.Dismissed
  );
}

export function canDismissInsight(insight: AIInsight): boolean {
  return (
    insight.status !== AIInsightStatus.Dismissed ||
    insight.humanVerdict !== AIInsightHumanVerdict.Dismissed
  );
}

export function canResolveInsight(insight: AIInsight): boolean {
  return (
    !insight.status || !AIInsightStatusHelper.isTerminalStatus(insight.status)
  );
}

/*
 * Returns only the quick-triage actions that make a valid transition from the
 * insight's current status and verdict.
 */
export function getAvailableQuickTriageActions(
  insight: AIInsight,
): Array<InsightQuickTriageAction> {
  const actions: Array<InsightQuickTriageAction> = [];
  if (canConfirmInsight(insight)) {
    actions.push("confirm");
  }
  if (canDismissInsight(insight)) {
    actions.push("dismiss");
  }
  if (canResolveInsight(insight)) {
    actions.push("resolve");
  }
  return actions;
}

export function getInsightReopenStatus(insight: AIInsight): AIInsightStatus {
  return insight.fixAiRunId
    ? AIInsightStatus.FixOpened
    : AIInsightStatus.ActionRequired;
}

export function captureInsightSnapshot(
  insight: AIInsight,
): InsightTriageSnapshot {
  return {
    insightId: insight.id?.toString() || "",
    status: insight.status,
    humanVerdict: insight.humanVerdict,
  };
}

export function cloneInsightWithState(
  insight: AIInsight,
  state: {
    status: AIInsightStatus | undefined;
    humanVerdict: AIInsightHumanVerdict | undefined;
  },
): AIInsight {
  const cloned: AIInsight = Object.assign(
    Object.create(Object.getPrototypeOf(insight)),
    insight,
  );
  if (state.status !== undefined) {
    cloned.status = state.status;
  } else {
    delete cloned.status;
  }
  if (state.humanVerdict !== undefined) {
    cloned.humanVerdict = state.humanVerdict;
  } else {
    delete cloned.humanVerdict;
  }
  return cloned;
}

/*
 * Computes the optimistic next state for an insight action, matching
 * AIInsightService's server-side transition rules.
 */
export function applyOptimisticInsightAction(
  insight: AIInsight,
  action: InsightQuickTriageAction,
): AIInsight {
  const reopenStatus: AIInsightStatus = getInsightReopenStatus(insight);

  if (action === "confirm") {
    return cloneInsightWithState(insight, {
      status:
        insight.status === AIInsightStatus.Dismissed
          ? reopenStatus
          : insight.status,
      humanVerdict: AIInsightHumanVerdict.Confirmed,
    });
  }

  if (action === "dismiss") {
    return cloneInsightWithState(insight, {
      status: AIInsightStatus.Dismissed,
      humanVerdict: AIInsightHumanVerdict.Dismissed,
    });
  }

  return cloneInsightWithState(insight, {
    status: AIInsightStatus.Resolved,
    humanVerdict: insight.humanVerdict || AIInsightHumanVerdict.Confirmed,
  });
}

/*
 * Whether the server endpoints can exactly undo `action` from `previous`:
 * Dismiss and Resolve always transition into a terminal state that /reopen
 * (and optional follow-up verdict/resolve) reverses; Confirm on a Dismissed
 * insight reverses via /verdict=Dismissed; Confirm on an already-open insight
 * has no endpoint to clear the verdict without closing it.
 */
export function canUndoInsightAction(
  action: InsightQuickTriageAction,
  previous: InsightTriageSnapshot,
): boolean {
  if (action === "dismiss" || action === "resolve") {
    return true;
  }
  return previous.status === AIInsightStatus.Dismissed;
}

export async function postInsightTriageAction(
  insightId: string,
  action: InsightQuickTriageAction | "reopen",
  // Reopens what was only noted: it is noted again, and asks for nothing.
  asNoted: boolean = false,
): Promise<void> {
  const payload: JSONObject =
    action === "confirm" || action === "dismiss"
      ? {
          insightId: insightId,
          verdict:
            action === "confirm"
              ? AIInsightHumanVerdict.Confirmed
              : AIInsightHumanVerdict.Dismissed,
        }
      : { insightId: insightId, ...(asNoted ? { asNoted: asNoted } : {}) };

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
}

/*
 * Replays the minimal sequence of insight endpoints to restore an insight to
 * its pre-action status and verdict.
 */
export async function restoreInsightFromSnapshot(
  snapshot: InsightTriageSnapshot,
): Promise<void> {
  if (snapshot.status === AIInsightStatus.Dismissed) {
    await postInsightTriageAction(snapshot.insightId, "dismiss");
    return;
  }

  if (snapshot.status === AIInsightStatus.Resolved) {
    await postInsightTriageAction(snapshot.insightId, "reopen");
    await postInsightTriageAction(snapshot.insightId, "resolve");
    return;
  }

  await postInsightTriageAction(
    snapshot.insightId,
    "reopen",
    snapshot.status === AIInsightStatus.Detected,
  );
  if (snapshot.humanVerdict === AIInsightHumanVerdict.Confirmed) {
    await postInsightTriageAction(snapshot.insightId, "confirm");
  }
}

export interface BulkInsightTriageProgress {
  completed: number;
  total: number;
}

/*
 * Bulk Dismiss / Resolve over the selected inbox rows, executed through the
 * shared runBulkAction runner so requests run with bounded concurrency and
 * per-item failure isolation.
 */
export async function runBulkInsightTriage(options: {
  insights: Array<AIInsight>;
  action: InsightBulkTriageAction;
  onProgress?: ((progress: BulkInsightTriageProgress) => void) | undefined;
}): Promise<BulkActionRunResult<AIInsight>> {
  const { insights, action, onProgress } = options;

  return await runBulkAction<AIInsight>({
    concurrency: BULK_ACTION_CONCURRENCY,
    isStoppable: false,
    actionProps: {
      items: insights,
      onBulkActionStart: () => {
        onProgress?.({ completed: 0, total: insights.length });
      },
      onProgressInfo: (info: ProgressInfo<AIInsight>) => {
        const completed: number =
          info.successItems.length +
          info.failed.length +
          (info.unchanged?.length || 0);
        onProgress?.({ completed, total: info.totalItems.length });
      },
      onBulkActionEnd: () => {
        // caller reconciles state from returned BulkActionRunResult
      },
    },
    step: async (insight: AIInsight): Promise<BulkItemOutcome> => {
      const insightId: string = insight.id?.toString() || "";
      if (!insightId) {
        return bulkItemUnchanged("Missing insight id.");
      }
      if (action === "dismiss" && !canDismissInsight(insight)) {
        return bulkItemUnchanged("Already dismissed.");
      }
      if (action === "resolve" && !canResolveInsight(insight)) {
        return bulkItemUnchanged("Already closed.");
      }

      await postInsightTriageAction(insightId, action);
      return BULK_ITEM_CHANGED;
    },
  });
}

/*
 * Undoes a bulk triage operation through the same shared runBulkAction runner.
 */
export async function runBulkInsightUndo(options: {
  snapshots: Array<InsightTriageSnapshot>;
}): Promise<BulkActionRunResult<InsightTriageSnapshot>> {
  const { snapshots } = options;

  return await runBulkAction<InsightTriageSnapshot>({
    concurrency: BULK_ACTION_CONCURRENCY,
    isStoppable: false,
    actionProps: {
      items: snapshots,
      onBulkActionStart: () => {},
      onProgressInfo: () => {},
      onBulkActionEnd: () => {},
    },
    step: async (snapshot: InsightTriageSnapshot): Promise<BulkItemOutcome> => {
      if (!snapshot.insightId) {
        return bulkItemUnchanged("Missing insight id.");
      }
      await restoreInsightFromSnapshot(snapshot);
      return BULK_ITEM_CHANGED;
    },
  });
}
