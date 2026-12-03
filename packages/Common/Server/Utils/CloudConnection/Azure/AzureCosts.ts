import {
  CLOUD_COST_DEFAULT_CURRENCY,
  CLOUD_SAVINGS_SOURCE_AZURE,
  CloudCostState,
  CloudSavingKind,
  getCloudCostResourceKey,
  toCloudCostDay,
} from "../../../../Types/Cloud/CloudCost";
import {
  CLOUD_COST_IN_USD_CHECK_MIN,
  isCloudCostUsd,
} from "../../../../Types/Cloud/CloudCostBasis";
import { CloudConnectionFailureKind } from "../../../../Types/CloudConnection/CloudConnectionTest";
import { JSONObject } from "../../../../Types/JSON";
import LlmProviderError from "../../LlmObservability/LlmProviderError";
import {
  readArray,
  readObject,
  readText,
} from "../../LlmObservability/LlmProviderHttp";
import { CloudCostRecord, CloudSavingRecord } from "../CloudConnectorTypes";
import AzureArm from "./AzureArm";
import { AzureCostReader, getAzureCostQueryQpu } from "./AzureCostManagement";

/*
 * WHAT AN AZURE SUBSCRIPTION COSTS, AND HOW TO SPEND LESS IN IT.
 *
 *   Cost Management Query (POST {management}/subscriptions/{id}/providers/
 *   Microsoft.CostManagement/query?api-version=2023-11-01):
 *     { type: "AmortizedCost" | "ActualCost", timeframe: "Custom",
 *       timePeriod: { from, to }, dataset: { granularity: "Daily",
 *         aggregation: { totalCost: { name: "Cost", function: "Sum" },
 *           totalCostUSD: { name: "CostUSD", function: "Sum" } },
 *         grouping: [ResourceId, ServiceName] } }
 *     -> { properties: { columns: [{ name }], rows: [[cost, costUSD,
 *          20261102, resourceId, service, currency]], nextLink } }
 *   A query groups by two dimensions at most: by resource and service. A
 *   resource's Region is the one OneUptime holds for it. Each cost comes
 *   in the subscription's billing currency and, as Microsoft converted it,
 *   in US dollars (CostUSD: #12585) - kept only when it is a conversion
 *   (hasAzureCostsInUsd): a Microsoft Customer Agreement keeps one, an
 *   Enterprise Agreement or pay-as-you-go subscription may not. Needs Cost
 *   Management Reader on the subscription. Every page is a query of its
 *   own, asked at the pace the tenant's quotas allow (AzureCostManagement).
 *   Amortized cost is read at every read and actual cost once a day
 *   (isAzureActualCostDue), so the bases cost the tenant half again its
 *   query units, not twice.
 *
 *   Azure Advisor (GET {management}/subscriptions/{id}/providers/
 *   Microsoft.Advisor/recommendations?api-version=2023-01-01&$filter=
 *   Category eq 'Cost'): its cost recommendations - shut down or resize an
 *   underused VM, reservations and savings plans worth buying, unused
 *   resources - with what each saves (extendedProperties.savingsAmount, a
 *   month, or annualSavingsAmount). Monitoring Reader may read them.
 */

export const AZURE_COST_MANAGEMENT_API_VERSION: string = "2023-11-01";
export const AZURE_ADVISOR_API_VERSION: string = "2023-01-01";
// Pages of one subscription's costs at most.
export const AZURE_COST_MAX_PAGES: number = 10;

/*
 * Cost Management's UsageDate -> "2026-11-02": a number in a query's rows
 * (20261102), text in some answers ("20261102").
 */
export function readAzureUsageDate(value: unknown): string {
  const text: string =
    typeof value === "number" && Number.isInteger(value)
      ? String(value)
      : readText(value);

  if (text.length !== 8) {
    return "";
  }

  return `${text.slice(0, 4)}-${text.slice(4, 6)}-${text.slice(6, 8)}`;
}

/*
 * The cost datasets Cost Management answers a query from: actual cost, as
 * billed - a reservation paid up front on the day it was bought - and
 * amortized cost, its purchase spread over the days and resources it
 * covered, with what it left unused as charges of their own.
 */
export type AzureCostType = "ActualCost" | "AmortizedCost";

/*
 * How long after a subscription's actual cost was read it is read again:
 * once a day, every other read (#11007). Its amortized cost is read at
 * every read - the basis the pages show by default - so the tenant's
 * query units are not spent twice over.
 */
export const AZURE_ACTUAL_COSTS_INTERVAL_MS: number = 20 * 60 * 60 * 1000;

// Whether a subscription's actual cost is due on this read.
export function isAzureActualCostDue(data: {
  lastReadAt?: string | undefined;
  now: Date;
}): boolean {
  const last: number = Date.parse(data.lastReadAt || "");

  return (
    !Number.isFinite(last) ||
    data.now.getTime() - last >= AZURE_ACTUAL_COSTS_INTERVAL_MS
  );
}

/*
 * One subscription's records on each basis, from its amortized rows and -
 * when they were read - its actual ones: one record per day, resource,
 * service and currency. Azure takes credits and prepayment off at the
 * billing account, which a subscription's connection cannot read, so a
 * subscription's net cost is its amortized cost. Without actual rows the
 * billed figure is nothing, and the read says it did not bring it.
 */
export function mergeAzureCostRecords(data: {
  amortized: Array<CloudCostRecord>;
  actual?: Array<CloudCostRecord> | undefined;
}): Array<CloudCostRecord> {
  const merged: Map<string, CloudCostRecord> = new Map();
  /*
   * Each dataset's dollars, when its read kept them (readAzureCosts keeps
   * a read's dollars whole or not at all): a record one dataset has and
   * the other has not is nothing in the other's dollars too. A record
   * billed in dollars is its own figure in them, and says none.
   */
  const hasInUsd: (record: CloudCostRecord) => boolean = (
    record: CloudCostRecord,
  ): boolean => {
    return (
      isCloudCostUsd(record.currency) || Number.isFinite(record.amountInUsd)
    );
  };
  const actualInUsd: boolean =
    data.actual !== undefined && data.actual.every(hasInUsd);
  const amortizedInUsd: boolean = data.amortized.every(hasInUsd);
  const keyOf: (record: CloudCostRecord) => string = (
    record: CloudCostRecord,
  ): string => {
    return JSON.stringify([
      record.accountId.toLowerCase(),
      record.day,
      record.resourceId,
      record.service,
      record.region,
      record.currency,
    ]);
  };
  const entryOf: (record: CloudCostRecord) => CloudCostRecord = (
    record: CloudCostRecord,
  ): CloudCostRecord => {
    const key: string = keyOf(record);
    const existing: CloudCostRecord | undefined = merged.get(key);

    if (existing) {
      return existing;
    }

    const isOther: boolean = !isCloudCostUsd(record.currency);
    const entry: CloudCostRecord = {
      accountId: record.accountId,
      day: record.day,
      service: record.service,
      region: record.region,
      resourceId: record.resourceId,
      currency: record.currency,
      amount: 0,
      amortizedAmount: 0,
      netAmount: 0,
      ...(isOther && actualInUsd ? { amountInUsd: 0 } : {}),
      ...(isOther && amortizedInUsd
        ? { amortizedAmountInUsd: 0, netAmountInUsd: 0 }
        : {}),
    };

    merged.set(key, entry);
    return entry;
  };

  for (const record of data.actual || []) {
    const entry: CloudCostRecord = entryOf(record);
    entry.amount += record.amount;

    if (actualInUsd && !isCloudCostUsd(record.currency)) {
      entry.amountInUsd = (entry.amountInUsd || 0) + record.amountInUsd!;
    }
  }

  for (const record of data.amortized) {
    const entry: CloudCostRecord = entryOf(record);
    entry.amortizedAmount = (entry.amortizedAmount || 0) + record.amount;
    entry.netAmount = (entry.netAmount || 0) + record.amount;

    if (amortizedInUsd && !isCloudCostUsd(record.currency)) {
      entry.amortizedAmountInUsd =
        (entry.amortizedAmountInUsd || 0) + record.amountInUsd!;
      entry.netAmountInUsd = (entry.netAmountInUsd || 0) + record.amountInUsd!;
    }
  }

  return Array.from(merged.values());
}

/*
 * Whether a read's dollars (CostUSD) are Microsoft's conversion of its
 * costs, so they may be kept: every cost billed in another currency has
 * them, of the same sign and never nothing for a cent or more - and at
 * least one is not its billed figure over again, which is what an
 * agreement that keeps no dollars answers when it does not leave them out
 * or give nothing (#12585). A cost billed in dollars is its own. A read
 * with nothing billed in another currency has nothing to convert.
 */
export function hasAzureCostsInUsd(records: Array<CloudCostRecord>): boolean {
  let other: boolean = false;
  let converted: boolean = false;

  for (const record of records) {
    if (isCloudCostUsd(record.currency) || record.amount === 0) {
      continue;
    }

    other = true;

    const inUsd: number | undefined = record.amountInUsd;

    if (inUsd === undefined || !Number.isFinite(inUsd)) {
      return false;
    }

    if (Math.abs(record.amount) >= CLOUD_COST_IN_USD_CHECK_MIN) {
      if (inUsd === 0 || Math.sign(inUsd) !== Math.sign(record.amount)) {
        return false;
      }
    }

    if (inUsd !== 0 && inUsd !== record.amount) {
      converted = true;
    }
  }

  return !other || converted;
}

/*
 * Whether Cost Management refused a query for asking for CostUSD: a
 * request it turns away for what it asked (400) that names it. Asked again
 * without it, the subscription's costs are read in its own currency, as
 * they were before dollars were kept.
 */
export function isAzureCostUsdRefused(error: unknown): boolean {
  if (!(error instanceof LlmProviderError) || error.statusCode !== 400) {
    return false;
  }

  return `${error.responseBody || ""} ${error.message || ""}`
    .toLowerCase()
    .includes("costusd");
}

// The period a query of the days from start to before end asks for.
export function getAzureCostPeriod(data: { start: Date; end: Date }): {
  from: string;
  to: string;
} {
  const lastDay: Date = new Date(data.end.getTime() - 1000);

  return {
    from: `${toCloudCostDay(data.start)}T00:00:00Z`,
    to: `${toCloudCostDay(lastDay)}T23:59:59Z`,
  };
}

// The query units a query of those days costs: one for each month it touches.
export function getAzureCostWindowQpu(data: {
  start: Date;
  end: Date;
}): number {
  return getAzureCostQueryQpu({ timePeriod: getAzureCostPeriod(data) });
}

export async function readAzureCosts(data: {
  costs: AzureCostReader;
  subscriptionId: string;
  start: Date;
  end: Date;
  // A resource's id (as getCloudCostResourceKey keeps it) -> its Region.
  regionsByResource: Map<string, string>;
  // Actual cost unless told: each row's amount is the dataset's cost.
  type?: AzureCostType | undefined;
}): Promise<{ records: Array<CloudCostRecord>; complete: boolean }> {
  try {
    return await queryAzureCosts({ ...data, inUsd: true });
  } catch (error) {
    if (!isAzureCostUsdRefused(error)) {
      throw error;
    }

    // Asked again from its first page, in its own currency alone.
    return await queryAzureCosts({ ...data, inUsd: false });
  }
}

/*
 * One query of a subscription's daily costs, each in its billing currency
 * and - asked inUsd - in US dollars as Microsoft converted it (CostUSD),
 * the dollars kept only when the read's are a conversion
 * (hasAzureCostsInUsd).
 */
async function queryAzureCosts(data: {
  costs: AzureCostReader;
  subscriptionId: string;
  start: Date;
  end: Date;
  regionsByResource: Map<string, string>;
  type?: AzureCostType | undefined;
  inUsd: boolean;
}): Promise<{ records: Array<CloudCostRecord>; complete: boolean }> {
  const records: Array<CloudCostRecord> = [];
  const body: JSONObject = {
    type: data.type || "ActualCost",
    timeframe: "Custom",
    timePeriod: getAzureCostPeriod(data),
    dataset: {
      granularity: "Daily",
      aggregation: {
        totalCost: { name: "Cost", function: "Sum" },
        ...(data.inUsd
          ? { totalCostUSD: { name: "CostUSD", function: "Sum" } }
          : {}),
      },
      grouping: [
        { type: "Dimension", name: "ResourceId" },
        { type: "Dimension", name: "ServiceName" },
      ],
    },
  };
  // Whether every page answered with a column of dollars.
  let hasUsdColumn: boolean = data.inUsd;

  const read: { complete: boolean } = await data.costs.query({
    scope: `/subscriptions/${encodeURIComponent(data.subscriptionId)}`,
    apiVersion: AZURE_COST_MANAGEMENT_API_VERSION,
    body,
    step: data.type === "AmortizedCost" ? "amortized cost query" : "cost query",
    maxPages: AZURE_COST_MAX_PAGES,
    onPage: (properties: JSONObject): void => {
      const columns: Array<string> = readArray(properties["columns"]).map(
        (column: unknown): string => {
          return readText(readObject(column)["name"]).toLowerCase();
        },
      );
      const at: (name: string) => number = (name: string): number => {
        return columns.indexOf(name.toLowerCase());
      };
      const costAt: number = at("Cost") >= 0 ? at("Cost") : at("PreTaxCost");
      const usdAt: number =
        at("CostUSD") >= 0 ? at("CostUSD") : at("PreTaxCostUSD");
      const dayAt: number = at("UsageDate");
      const resourceAt: number = at("ResourceId");
      const serviceAt: number = at("ServiceName");
      const currencyAt: number = at("Currency");

      // A page with rows and no dollars: the read has none to keep.
      if (usdAt < 0 && readArray(properties["rows"]).length > 0) {
        hasUsdColumn = false;
      }

      for (const rawRow of readArray(properties["rows"])) {
        const row: Array<unknown> = Array.isArray(rawRow)
          ? (rawRow as Array<unknown>)
          : [];
        const amount: number = Number(row[costAt]);
        const day: string = readAzureUsageDate(row[dayAt]);

        if (!day || !Number.isFinite(amount) || amount === 0) {
          continue;
        }

        const resourceId: string = getCloudCostResourceKey(
          "azure",
          readText(row[resourceAt]),
        );
        const currency: string =
          readText(row[currencyAt]) || CLOUD_COST_DEFAULT_CURRENCY;
        // A cost billed in dollars is its own figure in them: it says none.
        const inUsd: number =
          !isCloudCostUsd(currency) &&
          usdAt >= 0 &&
          row[usdAt] !== null &&
          row[usdAt] !== undefined &&
          row[usdAt] !== ""
            ? Number(row[usdAt])
            : NaN;

        records.push({
          accountId: data.subscriptionId,
          day,
          service: readText(row[serviceAt]),
          region: data.regionsByResource.get(resourceId) || "",
          resourceId,
          currency,
          amount,
          ...(Number.isFinite(inUsd) ? { amountInUsd: inUsd } : {}),
        });
      }
    },
  });

  /*
   * The read's dollars, kept whole or not at all: never a figure in
   * another currency said to be one in dollars.
   */
  if (!hasUsdColumn || !hasAzureCostsInUsd(records)) {
    for (const record of records) {
      delete record.amountInUsd;
    }
  }

  return { records, complete: read.complete };
}

// An amount as text ("123.4", as Advisor's properties write it) or a number.
function readNumber(value: unknown): number {
  const number: number =
    typeof value === "number" ? value : Number(readText(value));
  return Number.isFinite(number) ? number : 0;
}

// What an Advisor cost recommendation asks, as one of OneUptime's kinds.
export function getAzureSavingKind(data: {
  recommendationType: string;
  solution: string;
}): CloudSavingKind {
  const type: string = data.recommendationType.trim().toLowerCase();
  const words: string = data.solution.toLowerCase();

  if (type === "skuchange") {
    return CloudSavingKind.Rightsize;
  }

  if (type === "shutdown") {
    return CloudSavingKind.Idle;
  }

  if (
    words.includes("reserved instance") ||
    words.includes("reservation") ||
    words.includes("savings plan")
  ) {
    return CloudSavingKind.Commitment;
  }

  if (
    words.includes("right-size") ||
    words.includes("right size") ||
    words.includes("resize")
  ) {
    return CloudSavingKind.Rightsize;
  }

  if (
    words.includes("delete") ||
    words.includes("unattached") ||
    words.includes("unused") ||
    words.includes("idle") ||
    words.includes("shut down")
  ) {
    return CloudSavingKind.Idle;
  }

  if (words.includes("upgrade") || words.includes("newer")) {
    return CloudSavingKind.Upgrade;
  }

  return CloudSavingKind.Other;
}

// One Advisor recommendation as OneUptime keeps it; null for one that saves nothing.
export function readAzureAdvisorRecommendation(data: {
  item: JSONObject;
  subscriptionId: string;
}): CloudSavingRecord | null {
  const id: string = readText(data.item["id"]);
  const properties: JSONObject = readObject(data.item["properties"]);

  if (!id || readText(properties["category"]).toLowerCase() !== "cost") {
    return null;
  }

  const extended: JSONObject = readObject(properties["extendedProperties"]);
  const monthly: number = readNumber(extended["savingsAmount"]);
  const annual: number = readNumber(extended["annualSavingsAmount"]);
  const savings: number = monthly > 0 ? monthly : annual > 0 ? annual / 12 : 0;

  if (savings <= 0) {
    return null;
  }

  const description: JSONObject = readObject(properties["shortDescription"]);
  const solution: string =
    readText(description["solution"]) || readText(description["problem"]);
  const resourceId: string =
    readText(readObject(properties["resourceMetadata"])["resourceId"]) || "";

  return {
    recommendationId: id,
    accountId: data.subscriptionId,
    region: readText(extended["regionId"]) || readText(extended["location"]),
    resourceId,
    resourceType: readText(properties["impactedField"]),
    resourceName: readText(properties["impactedValue"]),
    kind: getAzureSavingKind({
      recommendationType: readText(extended["recommendationType"]),
      solution,
    }),
    action: solution || "Review",
    currentConfiguration: readText(extended["currentSku"]),
    recommendedConfiguration: readText(extended["targetSku"]),
    monthlySavings: savings,
    monthlyCost: null,
    currency:
      readText(extended["savingsCurrency"]) || CLOUD_COST_DEFAULT_CURRENCY,
    effort: readText(properties["impact"]),
    source: CLOUD_SAVINGS_SOURCE_AZURE,
  };
}

export async function readAzureAdvisor(data: {
  arm: AzureArm;
  subscriptionId: string;
}): Promise<{ recommendations: Array<CloudSavingRecord>; complete: boolean }> {
  const listed: { items: Array<JSONObject>; complete: boolean } =
    await data.arm.listAll(
      `${data.arm.getManagementBaseUrl()}/subscriptions/${encodeURIComponent(
        data.subscriptionId,
      )}/providers/Microsoft.Advisor/recommendations?api-version=${AZURE_ADVISOR_API_VERSION}&$filter=${encodeURIComponent(
        "Category eq 'Cost'",
      )}`,
      "Advisor recommendations",
    );

  return {
    recommendations: listed.items
      .map((item: JSONObject): CloudSavingRecord | null => {
        return readAzureAdvisorRecommendation({
          item,
          subscriptionId: data.subscriptionId,
        });
      })
      .filter((record: CloudSavingRecord | null): boolean => {
        return record !== null;
      }) as Array<CloudSavingRecord>,
    complete: listed.complete,
  };
}

// Why costs or savings could not be read, in words the person can act on.
export function describeAzureCostFailure(data: {
  error: unknown;
  what: "costs" | "savings";
}): { state: CloudCostState; message: string } {
  const failure: LlmProviderError | null =
    data.error instanceof LlmProviderError ? data.error : null;
  const message: string =
    data.error instanceof Error ? data.error.message : String(data.error);
  const body: string = (failure?.responseBody || "").toLowerCase();

  if (failure && failure.kind === CloudConnectionFailureKind.Permission) {
    return data.what === "costs"
      ? {
          state: CloudCostState.NotAllowed,
          message:
            "The app may not read the subscription's costs: give it Cost Management Reader (run the setup command again).",
        }
      : {
          state: CloudCostState.NotAllowed,
          message:
            "The app may not read Azure Advisor's recommendations: run the setup command again.",
        };
  }

  if (
    data.what === "costs" &&
    (body.includes("not supported") || body.includes("offer"))
  ) {
    return {
      state: CloudCostState.NotSetUp,
      message:
        "Cost Management does not answer for this subscription's offer type (a sponsorship or a free trial, for one).",
    };
  }

  return { state: CloudCostState.Failed, message: message.slice(0, 500) };
}
