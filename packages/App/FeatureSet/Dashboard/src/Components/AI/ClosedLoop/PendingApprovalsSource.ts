import { CLOSED_LOOP_COPY } from "./ClosedLoopOverviewCopy";
import {
  ClosedLoopPendingApprovalItem,
  parsePendingApprovalItems,
} from "Common/Types/AI/ClosedLoopOverview";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import {
  UNIFIED_APPROVAL_MAX_LIMIT,
  UnifiedApprovalDecisionAction,
  UnifiedApprovalEngine,
} from "Common/Types/Approval/UnifiedApproval";
import ExceptionCode from "Common/Types/Exception/ExceptionCode";
import { UNEXPLAINED_ERROR_MESSAGES } from "Common/Types/Exception/UnexplainedError";
import { JSONObject, JSONValue } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import Toast from "Common/UI/Utils/Toast";
import { translateText } from "Common/UI/Utils/TranslateTemplate";

// The approval inbox's calls: what waits for a person, and what they decide.

const UNIFIED_APPROVAL_LIST_ROUTE: string = "/unified-approval/list";
const UNIFIED_APPROVAL_DECIDE_ROUTE: string = "/unified-approval/decide";

export interface PendingApprovals {
  items: Array<ClosedLoopPendingApprovalItem>;
  totalCount: number;
}

export type FetchWorkflowPendingApprovalsFunction = (
  workflowId: ObjectID,
) => Promise<PendingApprovals>;

// What the runs of a workflow wait for. Rejects with why it could not be read.
export const fetchWorkflowPendingApprovals: FetchWorkflowPendingApprovalsFunction =
  async (workflowId: ObjectID): Promise<PendingApprovals> => {
    const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
      await API.post<JSONObject>({
        url: URL.fromString(APP_API_URL.toString()).addRoute(
          UNIFIED_APPROVAL_LIST_ROUTE,
        ),
        data: {
          engines: [UnifiedApprovalEngine.Workflow],
          subjectId: workflowId.toString(),
          limit: UNIFIED_APPROVAL_MAX_LIMIT,
        },
        headers: ModelAPI.getCommonHeaders(),
      });

    if (response instanceof HTTPErrorResponse) {
      // Who is not in the project, as a master admin may be, decides nothing.
      if (response.statusCode === ExceptionCode.NotAuthorizedException) {
        return { items: [], totalCount: 0 };
      }

      throw response;
    }

    // Requests that could not be read are named beside an empty list.
    const unread: JSONValue = response.data["degradedEngines"];

    if (Array.isArray(unread) && unread.length > 0) {
      throw new Error(UNEXPLAINED_ERROR_MESSAGES.server);
    }

    const items: Array<ClosedLoopPendingApprovalItem> =
      parsePendingApprovalItems(response.data["items"]);
    const totalCount: JSONValue = response.data["totalCount"];

    return {
      items: items,
      totalCount: typeof totalCount === "number" ? totalCount : items.length,
    };
  };

export type DecidePendingApprovalFunction = (
  item: ClosedLoopPendingApprovalItem,
  action: UnifiedApprovalDecisionAction,
) => Promise<void>;

// Decides, and says so in a toast. Rejects with the API's error when refused.
export const decidePendingApproval: DecidePendingApprovalFunction = async (
  item: ClosedLoopPendingApprovalItem,
  action: UnifiedApprovalDecisionAction,
): Promise<void> => {
  const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
    await API.post<JSONObject>({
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
    });

  if (response instanceof HTTPErrorResponse) {
    throw response;
  }

  const decided: string =
    action === UnifiedApprovalDecisionAction.Approve
      ? CLOSED_LOOP_COPY.approvalApprovedToast
      : CLOSED_LOOP_COPY.approvalDismissedToast;

  Toast.success(translateText(decided) || decided);
};
