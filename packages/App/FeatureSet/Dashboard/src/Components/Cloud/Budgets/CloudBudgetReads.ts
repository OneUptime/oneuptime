import CloudBudget from "Common/Models/DatabaseModels/CloudBudget";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import { CloudBudgetScope } from "Common/Types/Cloud/CloudBudget";
import {
  CloudBudgetPageResult,
  CloudCostForecastResult,
} from "Common/Types/Cloud/CloudBudgetReads";
import { CloudCostBasis } from "Common/Types/Cloud/CloudCostBasis";
import { CloudCostForecastGrowth } from "Common/Types/Cloud/CloudCostForecast";
import { CloudCostRule } from "Common/Types/Cloud/CloudCostRules";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import PermissionGate from "Common/UI/Utils/PermissionGate";

/*
 * WHAT THE BUDGET AND FORECAST PAGES READ (#11008).
 *
 * A budget's page reads POST /cloud-budget/:id/spend: its period month by
 * month, this month's days, the months before them and the forecast of the
 * months ahead. The Forecast page reads POST /cloud-budget/forecast for the
 * scope picked: every account, one account, a cost group or a service.
 * Both are read as the person may read the budget and the costs; the
 * server works them out (CloudBudgetFigures).
 */

export interface CloudCostForecastAsk {
  scope: CloudBudgetScope;
  cloudAccountId?: ObjectID | undefined;
  cloudCostGroupId?: ObjectID | undefined;
  filterRules?: Array<CloudCostRule> | undefined;
  currency?: string | undefined;
  basis?: CloudCostBasis | undefined;
  monthsAhead?: number | undefined;
  growth?: CloudCostForecastGrowth | null | undefined;
}

async function post<T>(route: string, data: JSONObject): Promise<T> {
  const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
    await API.post<JSONObject>({
      url: URL.fromString(APP_API_URL.toString()).addRoute(route),
      data,
      headers: ModelAPI.getCommonHeaders(),
    });

  if (response instanceof HTTPErrorResponse) {
    throw response;
  }

  return response.data as unknown as T;
}

export async function fetchCloudBudgetPage(
  budgetId: ObjectID,
): Promise<CloudBudgetPageResult> {
  return await post<CloudBudgetPageResult>(
    `/cloud-budget/${budgetId.toString()}/spend`,
    {},
  );
}

// A forecast's request as the API reads it.
export function toCloudCostForecastBody(ask: CloudCostForecastAsk): JSONObject {
  const body: JSONObject = { scope: ask.scope };

  if (ask.cloudAccountId) {
    body["cloudAccountId"] = ask.cloudAccountId.toString();
  }

  if (ask.cloudCostGroupId) {
    body["cloudCostGroupId"] = ask.cloudCostGroupId.toString();
  }

  if (ask.filterRules) {
    body["filterRules"] = ask.filterRules as unknown as JSONObject;
  }

  if (ask.currency) {
    body["currency"] = ask.currency;
  }

  if (ask.basis) {
    body["basis"] = ask.basis;
  }

  if (ask.monthsAhead) {
    body["monthsAhead"] = ask.monthsAhead;
  }

  if (ask.growth) {
    body["growth"] = ask.growth as unknown as JSONObject;
  }

  return body;
}

export async function fetchCloudCostForecast(
  ask: CloudCostForecastAsk,
): Promise<CloudCostForecastResult> {
  return await post<CloudCostForecastResult>(
    `/cloud-budget/forecast`,
    toCloudCostForecastBody(ask),
  );
}

/*
 * What a budget's page reads of the budget itself, by every reader of the
 * budget: its settings, whom it tells, and what it has spent and is
 * heading for.
 */
export const CLOUD_BUDGET_PAGE_SELECT: JSONObject = {
  _id: true,
  name: true,
  description: true,
  isEnabled: true,
  scope: true,
  cloudAccountId: true,
  cloudAccount: { name: true },
  cloudCostGroupId: true,
  cloudCostGroup: { name: true, cloudCostViewId: true },
  filterRules: true,
  monthlyAmount: true,
  currency: true,
  costBasis: true,
  period: true,
  fiscalYearStartMonth: true,
  planSplit: true,
  monthlyPlan: true,
  alertThresholds: true,
  alertOnProjection: true,
  alertOnAnomaly: true,
  unusualDayThreshold: true,
  unusualDayThresholdUnit: true,
  notifyCostGroupTeam: true,
  notifyUsers: { name: true, email: true },
  notifyTeams: { name: true },
  onCallDutyPolicies: { name: true },
  alertSeverity: { name: true },
  spentThisMonth: true,
  projectedThisMonth: true,
  spentThisPeriod: true,
  projectedThisPeriod: true,
  lastCheckedAt: true,
};

// The column the thresholds a budget passed this period are kept in.
export const CLOUD_BUDGET_ALERT_STATE_COLUMN: string = "alertState";

/*
 * Whether the page reads which thresholds the budget passed this period.
 * They are in its alert state, which OneUptime keeps to itself - nobody
 * but a master admin may read it (CloudBudget.alertState) - so it is asked
 * for, beside CLOUD_BUDGET_PAGE_SELECT, only by a reader who may read it
 * (PermissionGate.canReadColumn). The server refuses a whole read that
 * selects a column its reader may not read: asked of everyone, the
 * budget's page was an error for every reader of the budget
 * (SelectedColumnsEveryReaderReads).
 */
export function readsCloudBudgetPassedThresholds(): boolean {
  return PermissionGate.canReadColumn(
    new CloudBudget(),
    CLOUD_BUDGET_ALERT_STATE_COLUMN,
  );
}

/*
 * The thresholds a budget passed this period, as its alert state says; or
 * null when the page did not read it, and says nothing of them rather than
 * that none passed.
 */
export function getCloudBudgetPassedThresholds(data: {
  budget: CloudBudget;
  isAlertStateRead: boolean;
}): Array<number> | null {
  if (!data.isAlertStateRead) {
    return null;
  }

  const thresholds: unknown = (
    data.budget.alertState as { thresholds?: unknown } | undefined
  )?.thresholds;

  return Array.isArray(thresholds)
    ? thresholds.filter((threshold: unknown): threshold is number => {
        return typeof threshold === "number";
      })
    : [];
}
