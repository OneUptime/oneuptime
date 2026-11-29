import {
  addUtcDays,
  addUtcMonths,
  startOfUtcDay,
  startOfUtcMonth,
} from "Common/Types/Cloud/CloudCost";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";
import { CloudCostDimension, CloudCostRestKind } from "./CloudCostReads";

/*
 * HOW THE COSTS PAGES BREAK THE SPEND DOWN.
 *
 * "Where the money goes" lists what cost the most in a period - this
 * month, last month or the last 30 days, in UTC days as the clouds bill -
 * by service, Region, account or resource, by App Platforms environment
 * or app, by a tag's value, or by a cost view's groups. A breakdown by
 * environment, app, tag or group lists only those, and says under the
 * list what the rest of the spend came to. React-free: App tests read the
 * windows and the names a breakdown's keys are drawn with.
 */

export enum CloudCostPeriod {
  ThisMonth = "this-month",
  LastMonth = "last-month",
  Last30Days = "last-30-days",
}

export const CLOUD_COST_PERIOD_OPTIONS: Array<{
  label: string;
  value: CloudCostPeriod;
}> = [
  { label: translationKey("This month"), value: CloudCostPeriod.ThisMonth },
  { label: translationKey("Last month"), value: CloudCostPeriod.LastMonth },
  { label: translationKey("Last 30 days"), value: CloudCostPeriod.Last30Days },
];

// A period's first and last moment: whole UTC days, up to now.
export function getCloudCostPeriodWindow(
  period: CloudCostPeriod,
  now: Date,
): { start: Date; end: Date } {
  const monthStart: Date = startOfUtcMonth(now);

  if (period === CloudCostPeriod.LastMonth) {
    return {
      start: addUtcMonths(monthStart, -1),
      end: new Date(monthStart.getTime() - 1),
    };
  }

  if (period === CloudCostPeriod.Last30Days) {
    return { start: addUtcDays(startOfUtcDay(now), -29), end: now };
  }

  return { start: monthStart, end: now };
}

export const CLOUD_COST_DIMENSION_OPTIONS: Array<{
  label: string;
  value: CloudCostDimension;
}> = [
  { label: translationKey("Services"), value: "service" },
  { label: translationKey("Regions"), value: "region" },
  { label: translationKey("Accounts"), value: "cloudAccountId" },
  { label: translationKey("Resources"), value: "resourceId" },
  { label: translationKey("Environments"), value: "environment" },
  { label: translationKey("Apps"), value: "app" },
  { label: translationKey("Tags"), value: "tag" },
  // A cost view's groups: teams, products, cost centers (CloudCostView).
  { label: translationKey("Cost groups"), value: "group" },
];

/*
 * The breakdowns "Where the money goes" offers: every one, but on an
 * account's own Costs no Accounts choice - the page is one account's.
 */
export function getCloudCostDimensionOptions(isOneAccount: boolean): Array<{
  label: string;
  value: CloudCostDimension;
}> {
  return CLOUD_COST_DIMENSION_OPTIONS.filter(
    (option: { value: CloudCostDimension }): boolean => {
      return !isOneAccount || option.value !== "cloudAccountId";
    },
  );
}

/*
 * HOW THE CARD'S DESCRIPTION NAMES EACH BREAKDOWN (#11570).
 *
 * "Where the money goes" says in one sentence what it breaks the spend
 * down by (BREAKDOWN_DESCRIPTION, and BREAKDOWN_DESCRIPTION_ONE_ACCOUNT on
 * an account's own Costs, which offers no Accounts choice). The sentence
 * is written by hand, so it can fall behind the choices: Cost groups came
 * after it, and it named seven of the eight in every language.
 *
 * Each breakdown says here how the sentence names it, as the English
 * writes it in the middle of the sentence. A Record over every breakdown,
 * so a new one does not compile until it says how the description names
 * it, and CloudCostBreakdownDescription holds each description to naming
 * every breakdown its card offers, and no other.
 */
export const BREAKDOWN_NAMED_IN_DESCRIPTION: Readonly<
  Record<CloudCostDimension, string>
> = {
  service: "service",
  region: "Region",
  cloudAccountId: "account",
  resourceId: "resource",
  environment: "App Platforms environment",
  app: "app",
  tag: "tag",
  group: "cost group",
};

// "Where the money goes", in a sentence: every choice it offers.
export const BREAKDOWN_DESCRIPTION: string = translationKey(
  "What cost the most: by service, Region, account or resource, by App Platforms environment or app, by tag, or by cost group.",
);
// On an account's own Costs, which has no Accounts choice.
export const BREAKDOWN_DESCRIPTION_ONE_ACCOUNT: string = translationKey(
  "What cost the most: by service, Region or resource, by App Platforms environment or app, by tag, or by cost group.",
);

// The description over the choices the card offers (getCloudCostDimensionOptions).
export function getBreakdownDescription(isOneAccount: boolean): string {
  return isOneAccount
    ? BREAKDOWN_DESCRIPTION_ONE_ACCOUNT
    : BREAKDOWN_DESCRIPTION;
}

/*
 * What a breakdown by environment, app or tag says under its list: what
 * the rest of the period's spend came to, and why it is not in the list.
 */
export const BREAKDOWN_REST_LABELS: Readonly<
  Record<CloudCostRestKind, string>
> = {
  "not-in-environment": translationKey(
    "{{amount}} is not in an App Platforms environment.",
  ),
  "not-one-app": translationKey(
    "{{amount}} is billed to an environment as a whole, not to one app.",
  ),
  "without-tag": translationKey("{{amount}} does not carry this tag."),
  "not-in-group": translationKey("{{amount}} is in no group."),
};

// A cost with no value for the dimension, as its row is named.
export const NO_REGION: string = translationKey("No Region");
export const NO_RESOURCE: string = translationKey("Not billed to a resource");
export const UNKNOWN_ACCOUNT: string = translationKey(
  "An account since removed",
);
export const UNNAMED_SERVICE: string = translationKey("Unnamed service");

export interface CloudCostShareLabel {
  // English to translate (`isTranslated` false), or as written.
  label: string;
  isAsWritten: boolean;
  // The whole key, under the pointer, for a label cut from it.
  title?: string | undefined;
}

/*
 * A resource's name from the id its cloud bills it under: the last part of
 * an Azure ARM id (".../virtualMachines/web-1") or a Google Cloud resource
 * name, the whole of anything else (an AWS ARN's resource after its last
 * "/" or ":").
 */
export function getCloudCostResourceName(resourceId: string): string {
  /*
   * The id without the slashes it ends in, by a loop: the id is the
   * cloud's, and a pattern for "slashes at the end" is retried from every
   * slash of a long run of them (time that grows with its square).
   */
  const spaced: string = (resourceId || "").trim();
  let end: number = spaced.length;

  while (end > 0 && spaced.charAt(end - 1) === "/") {
    end--;
  }

  const trimmed: string = spaced.slice(0, end);

  if (!trimmed) {
    return "";
  }

  const slash: number = trimmed.lastIndexOf("/");

  if (slash >= 0 && slash < trimmed.length - 1) {
    return trimmed.slice(slash + 1);
  }

  const colon: number = trimmed.lastIndexOf(":");

  if (colon >= 0 && colon < trimmed.length - 1) {
    return trimmed.slice(colon + 1);
  }

  return trimmed;
}

export function getCloudCostShareLabel(data: {
  dimension: CloudCostDimension;
  key: string;
  // CloudAccount id -> its name.
  accountNames: Map<string, string>;
}): CloudCostShareLabel {
  const key: string = data.key || "";

  if (data.dimension === "cloudAccountId") {
    const name: string | undefined = data.accountNames.get(key);
    return name
      ? { label: name, isAsWritten: true }
      : { label: UNKNOWN_ACCOUNT, isAsWritten: false };
  }

  if (!key) {
    return {
      label:
        data.dimension === "region"
          ? NO_REGION
          : data.dimension === "resourceId"
            ? NO_RESOURCE
            : UNNAMED_SERVICE,
      isAsWritten: false,
    };
  }

  if (data.dimension === "resourceId") {
    const name: string = getCloudCostResourceName(key);
    return { label: name, isAsWritten: true, title: key };
  }

  return { label: key, isAsWritten: true };
}
