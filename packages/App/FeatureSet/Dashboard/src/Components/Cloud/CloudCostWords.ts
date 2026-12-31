import { percentInSentence } from "../ResourcePart/SentenceDigits";
import { getNumberLocale } from "Common/Types/DateLanguage";
import {
  CloudAccountCostSummary,
  CloudCostState,
  CloudCostTotals,
  getCloudCostChangePercent,
} from "Common/Types/Cloud/CloudCost";
import { CloudProvider } from "Common/Types/Cloud/CloudPlatform";
import { writeReaderMoment } from "Common/UI/Utils/ReaderMoments";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";

/*
 * HOW THE CLOUD PAGES SAY WHAT THE CLOUDS COST.
 *
 * Money in the reader's own way of writing it - "$4,120", "4.120 €",
 * "۴٬۱۲۰ US$" - whole above a thousand, with cents below; how this month
 * compares with last month at the same point; and why an account's costs
 * could not be read, with what to do about it in each cloud's own words.
 * React-free: App tests and the pages both read it.
 */

export const SPEND_THIS_MONTH: string = translationKey("Spend this month");
export const PROJECTED_MONTH: string = translationKey("On course for");
export const LAST_MONTH: string = translationKey("Last month");
export const LAST_30_DAYS: string = translationKey("Last 30 days");
export const SAVINGS_AVAILABLE: string = translationKey("Savings available");

export const SO_FAR_THIS_MONTH: string = translationKey("So far this month");
export const AT_THIS_WEEKS_PACE: string = translationKey(
  "At the last week's pace",
);
export const MORE_THAN_LAST_MONTH: string = translationKey(
  "{{percent}} more than last month by now",
);
export const LESS_THAN_LAST_MONTH: string = translationKey(
  "{{percent}} less than last month by now",
);
export const SAME_AS_LAST_MONTH: string = translationKey(
  "The same as last month by now",
);
export const PER_MONTH: string = translationKey("a month");

// Why an account's costs could not be read, as its status says it.
export const COST_STATE_LABELS: Readonly<Record<CloudCostState, string>> = {
  [CloudCostState.Reading]: translationKey("Reading"),
  [CloudCostState.NotAllowed]: translationKey("Needs permission"),
  [CloudCostState.NotSetUp]: translationKey("Not set up"),
  [CloudCostState.Failed]: translationKey("Could not read"),
  [CloudCostState.Queued]: translationKey("Queued"),
};

/*
 * Why a queued account's costs are not read yet, and when they are: its
 * cloud limits how fast costs are read (Azure Cost Management, a tenant at
 * a time), so they wait their turn - read at the connection's first read
 * from then, or with its next read once that time has passed.
 */
export const QUEUED_COSTS_READ_AT: string = translationKey(
  "Your cloud limits how fast costs can be read, so these are read next, at about {{time}}.",
);
export const QUEUED_COSTS_NEXT_READ: string = translationKey(
  "Your cloud limits how fast costs can be read, so these are read with the connection's next read.",
);

/*
 * Before any account's costs are read, when every one of them is queued:
 * in place of the steps to set them up, which are done.
 */
export const COSTS_QUEUED_NOTE: string = translationKey(
  "Your accounts' costs are read in turn, as fast as their cloud allows.",
);

export function getCloudQueuedCostsLine(data: {
  nextReadAt: string | undefined;
  now: Date;
  translator: Translator;
}): string {
  const at: number = Date.parse(data.nextReadAt || "");

  if (!Number.isFinite(at) || at <= data.now.getTime()) {
    return (
      data.translator.translateText(QUEUED_COSTS_NEXT_READ) ||
      QUEUED_COSTS_NEXT_READ
    );
  }

  return data.translator.translateTemplate(QUEUED_COSTS_READ_AT, {
    time: writeReaderMoment(new Date(at)),
  });
}

/*
 * What to do so an account's costs are read, by cloud: the guide's section
 * a Costs page links to.
 */
export const COST_SETUP_DOCS_PATHS: Readonly<Record<CloudProvider, string>> = {
  [CloudProvider.AWS]: "/docs/telemetry/cloud-costs#amazon-web-services",
  [CloudProvider.Azure]: "/docs/telemetry/cloud-costs#microsoft-azure",
  [CloudProvider.GCP]: "/docs/telemetry/cloud-costs#google-cloud",
};

/*
 * What each cloud needs before its costs are read, in a sentence: what the
 * pages show before an account's costs come in, and beside an account
 * whose could not be read. A connection made before costs were read needs
 * its setup command run again - it is what gives the access.
 */
export const COST_SETUP_STEPS: Readonly<Record<CloudProvider, string>> = {
  [CloudProvider.AWS]: translationKey(
    "Turn on Cost Explorer once, in the account's Billing and Cost Management console - its first figures come within a day - and run the connection's setup command again so it may read them.",
  ),
  [CloudProvider.Azure]: translationKey(
    "Run the connection's setup command again: it gives the connection the Cost Management Reader role.",
  ),
  [CloudProvider.GCP]: translationKey(
    "Export your billing to BigQuery, then name the export's table in the connection's settings, under Billing export table.",
  ),
};

// The same for the ways to spend less, each from its cloud's recommender.
export const SAVINGS_SETUP_STEPS: Readonly<Record<CloudProvider, string>> = {
  [CloudProvider.AWS]: translationKey(
    "Opt in to Cost Optimization Hub once, in the Billing and Cost Management console, and run the connection's setup command again so it may read it.",
  ),
  [CloudProvider.Azure]: translationKey(
    "Nothing to turn on: Azure Advisor's cost recommendations are read with the connection's Monitoring Reader role.",
  ),
  [CloudProvider.GCP]: translationKey(
    "Run the connection's setup command again: it turns on the Recommender API and lets the connection read it.",
  ),
};

/*
 * Where each cloud's ways to spend less are explained: its own section,
 * which says what its recommender needs beside its costs. The clouds'
 * names are its headings in every docs language, so the anchors hold in
 * each.
 */
export const SAVINGS_SETUP_DOCS_PATHS: Readonly<Record<CloudProvider, string>> =
  COST_SETUP_DOCS_PATHS;

/*
 * What to do so an account's commitments are read, by cloud, beside its
 * cloud's own words: AWS reads them with four Cost Explorer actions of
 * their own, so an older connection runs its setup command again; Azure's
 * come from Cost Management and Google Cloud's from the billing export,
 * as the costs do, so their steps are the costs' own. Each links to its
 * cloud's section of the guide (COST_SETUP_DOCS_PATHS).
 */
export const COMMITMENT_SETUP_STEPS: Readonly<Record<CloudProvider, string>> = {
  [CloudProvider.AWS]: translationKey(
    "Run the connection's setup command again: it lets the connection read Savings Plans and Reserved Instances.",
  ),
  [CloudProvider.Azure]: COST_SETUP_STEPS[CloudProvider.Azure],
  [CloudProvider.GCP]: COST_SETUP_STEPS[CloudProvider.GCP],
};

/*
 * The step for an account whose commitments are not read, when one fits
 * why: a refusal, on every cloud; or, on Google Cloud, no billing export
 * named yet. Not set up on AWS (a GovCloud account, billed through another)
 * and on Azure (an offer type Cost Management does not answer for) has no
 * step to take, and a failed read is tried again the next day: their own
 * words say so.
 */
export function getCloudCommitmentSetupStep(data: {
  provider: string;
  state: string;
}): string | undefined {
  const provider: CloudProvider = data.provider as CloudProvider;

  if (!COMMITMENT_SETUP_STEPS[provider]) {
    return undefined;
  }

  if (
    data.state === CloudCostState.NotAllowed ||
    (data.state === CloudCostState.NotSetUp && provider === CloudProvider.GCP)
  ) {
    return COMMITMENT_SETUP_STEPS[provider];
  }

  return undefined;
}

/*
 * Where turning on AWS's costs per resource is explained: resource-level
 * data in the account's Cost Management preferences, then the connection's
 * Costs per resource setting. Costs' breakdown by resource and by tag link
 * to it while an AWS account reads none.
 */
export const RESOURCE_COSTS_DOCS_PATH: string =
  "/docs/telemetry/cloud-costs#costs-per-resource";

/*
 * An amount of money as the reader writes money: whole from a thousand
 * ("$4,120"), two decimals below it ("$12.40"), and under a cent as "<$0.01"
 * would mislead - a cent and more is what any bill says.
 */
export function formatCloudMoney(data: {
  amount: number;
  currency: string;
  translator: Translator;
  // Always whole: a tile with room for few characters.
  whole?: boolean | undefined;
  /*
   * Whole when it has no cents: an amount a person set - a budget of
   * "$500", not "$500.00" - and nothing spent yet ("$0").
   */
  wholeWhenRound?: boolean | undefined;
}): string {
  const amount: number = Number.isFinite(data.amount) ? data.amount : 0;
  const isWhole: boolean =
    data.whole === true ||
    Math.abs(amount) >= 1000 ||
    (data.wholeWhenRound === true && Number.isInteger(amount));

  try {
    return new Intl.NumberFormat(
      getNumberLocale(data.translator.language || "en"),
      {
        style: "currency",
        currency: (data.currency || "USD").toUpperCase(),
        minimumFractionDigits: isWhole ? 0 : 2,
        maximumFractionDigits: isWhole ? 0 : 2,
      },
    ).format(amount);
  } catch {
    return `${(data.currency || "USD").toUpperCase()} ${amount.toFixed(isWhole ? 0 : 2)}`;
  }
}

/*
 * How this month compares with last month by the same day, as one line
 * under a tile, or null with nothing to compare with.
 */
export function getCloudSpendChangeLine(data: {
  current: number;
  previous: number;
  translator: Translator;
}): { text: string; tone: "up" | "down" | "flat" } | null {
  const percent: number | null = getCloudCostChangePercent({
    current: data.current,
    previous: data.previous,
  });

  if (percent === null) {
    return null;
  }

  const rounded: number = Math.round(Math.abs(percent));

  if (rounded === 0) {
    return {
      text:
        data.translator.translateText(SAME_AS_LAST_MONTH) || SAME_AS_LAST_MONTH,
      tone: "flat",
    };
  }

  return {
    text: data.translator.translateTemplate(
      percent > 0 ? MORE_THAN_LAST_MONTH : LESS_THAN_LAST_MONTH,
      { percent: percentInSentence(rounded) },
    ),
    tone: percent > 0 ? "up" : "down",
  };
}

// Whether any account's costs are read: the pages show figures, or the way to set them up.
export function hasCloudCosts(totals: CloudCostTotals): boolean {
  return totals.accountsRead > 0;
}

/*
 * Figures in US dollars that count an account billed in another currency
 * (#12585) say so once, quietly: its costs are its cloud's own conversion
 * of them, never OneUptime's, so they can differ from its invoice.
 */
export const COSTS_CONVERTED_NOTE: string = translationKey(
  "Costs billed in another currency are shown in US dollars, as their cloud converted them.",
);

// Whether the figures count an account billed in another currency, as its cloud converted it.
export function hasConvertedCloudCosts(totals: CloudCostTotals): boolean {
  return totals.accountsConverted > 0;
}

/*
 * The accounts whose costs are not read, with why: what the Costs pages
 * list under their figures, so a missing account is never read as costing
 * nothing.
 */
export interface CloudCostGap {
  accountName: string;
  provider: string;
  state: CloudCostState;
  message: string;
}

export function getCloudCostGaps(
  accounts: Array<{
    name: string;
    provider: string;
    summary: CloudAccountCostSummary | null;
  }>,
): Array<CloudCostGap> {
  const gaps: Array<CloudCostGap> = [];

  for (const account of accounts) {
    if (!account.summary || account.summary.state === CloudCostState.Reading) {
      continue;
    }

    gaps.push({
      accountName: account.name,
      provider: account.provider,
      state: account.summary.state,
      message: account.summary.message || "",
    });
  }

  return gaps;
}
