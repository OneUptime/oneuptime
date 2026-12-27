import { PlanType } from "./SubscriptionPlan";

/*
 * The public pay-as-you-go rates, as advertised on
 * https://oneuptime.com/pricing.
 *
 * These live in Types (and not next to the metered plans, which are
 * server-only) because two very different places need the same numbers: the
 * server meters and bills against them, and the dashboard has to tell a Free
 * plan user what they are about to be charged before they commit to it. A
 * price quoted in the product that disagrees with the price on the invoice is
 * worse than quoting no price at all, so there is exactly one copy.
 */

// Telemetry ingest - logs, traces, metrics, profiles and security events.
export const TELEMETRY_PRICE_IN_USD_PER_GB: number = 0.1;

/*
 * Session replay recordings travel on the same ingestion key as the rest of
 * telemetry but are priced well above it, on purpose - see
 * SessionReplayDataIngestMeteredPlan. They come with the Growth plan and the
 * plans above it: a project below is neither recorded nor billed for them, so
 * what quotes this price to one says which plan it belongs to.
 */
export const SESSION_REPLAY_PRICE_IN_USD_PER_GB: number = 2;

// The retention the per-GB telemetry prices above are quoted for.
export const TELEMETRY_PRICE_RETENTION_IN_DAYS: number = 15;

/*
 * The fewest days of retention telemetry is billed for. Telemetry is billed
 * per GB per day kept, but ingesting a GB - writing, indexing and merging it -
 * costs the same however soon it is deleted, so a day or two of retention
 * would bill less than the GB costs to ingest. Telemetry kept for less is
 * billed as kept this long; it is still deleted when its own retention says.
 * Session replay is not floored: it is billed at twenty times the telemetry
 * rate, and an application can choose to keep its recordings for one day.
 */
export const TELEMETRY_MINIMUM_BILLABLE_RETENTION_IN_DAYS: number = 7;

/*
 * Active monitoring. Every monitor except a Manual one is an active monitor -
 * see MonitorTypeHelper.isBilledAsActiveMonitor.
 */
export const ACTIVE_MONITOR_PRICE_IN_USD_PER_MONTH: number = 1;

/*
 * Whether a project is told the price of what it is about to add: only on
 * the Free plan of an install that bills (OneUptime Cloud), the one case
 * where a person adds pay-as-you-go charges without having agreed to a paid
 * plan. A plan that includes what it adds, and an install without billing,
 * are told nothing.
 *
 * Fails closed: no billing, no plan, or a plan the install does not know
 * says nothing - quoting a price to someone who will never see an invoice
 * is worse than staying quiet. One rule for every place that quotes one:
 * the Dashboard's guided setups (Utils/PayAsYouGo's isProjectOnFreePlan)
 * and Ask AI's setup card (#9995).
 */
export function isPayAsYouGoPriceQuoted(data: {
  isBillingEnabled: boolean;
  plan: PlanType | null | undefined;
}): boolean {
  return data.isBillingEnabled && data.plan === PlanType.Free;
}

/*
 * Data Observability's watched tables. Every project watches its first tables
 * free, then pays per table a month, and less per table from a volume threshold
 * up. These are the rates OneUptime Cloud lists. An install that bills can set
 * its own (billing.watchedTables in the Helm chart), which reach the server as
 * WatchedTablePricingConfig.
 */
export interface WatchedTablePricing {
  includedTables: number;
  pricePerTableInUSD: number;
  volumeThresholdInTables: number;
  volumePricePerTableInUSD: number;
}

export const DEFAULT_WATCHED_TABLE_PRICING: WatchedTablePricing = {
  includedTables: 100,
  pricePerTableInUSD: 1,
  volumeThresholdInTables: 1000,
  volumePricePerTableInUSD: 0.25,
};

// What a project watching that many tables pays for a month.
export function getWatchedTablesCostInUSD(
  tableCount: number,
  pricing: WatchedTablePricing,
): number {
  const billedTables: number = Math.max(0, tableCount - pricing.includedTables);
  const tablesAtVolumePrice: number = Math.max(
    0,
    tableCount -
      Math.max(pricing.volumeThresholdInTables, pricing.includedTables),
  );

  return (
    (billedTables - tablesAtVolumePrice) * pricing.pricePerTableInUSD +
    tablesAtVolumePrice * pricing.volumePricePerTableInUSD
  );
}

/*
 * The same month in cents, which is what reaches the payment provider: its price
 * is one cent a unit, so the rates above stay the only copy of what a table costs.
 */
export function getWatchedTablesCostInCents(
  tableCount: number,
  pricing: WatchedTablePricing,
): number {
  return Math.round(getWatchedTablesCostInUSD(tableCount, pricing) * 100);
}

// The rates in a sentence, as the pricing page and its markdown say them.
export function describeWatchedTablePricing(
  pricing: WatchedTablePricing,
): string {
  const price: string = formatPriceInUSD(pricing.pricePerTableInUSD);
  const base: string =
    pricing.includedTables > 0
      ? `First ${pricing.includedTables.toLocaleString("en-US")} tables free, then ${price} per table a month`
      : `${price} per table a month`;

  if (pricing.volumePricePerTableInUSD === pricing.pricePerTableInUSD) {
    return base;
  }

  return `${base}, ${formatPriceInUSD(pricing.volumePricePerTableInUSD)} above ${pricing.volumeThresholdInTables.toLocaleString("en-US")}`;
}

export const PRICING_PAGE_URL: string = "https://oneuptime.com/pricing";

/**
 * Money as the pricing page writes it: `$1` rather than `$1.00`, but `$0.10`
 * rather than `$0.1`. In-app copy that quotes a rate should read exactly like
 * the page the user will check it against.
 */
export function formatPriceInUSD(amountInUSD: number): string {
  if (Number.isInteger(amountInUSD)) {
    return `$${amountInUSD}`;
  }

  return `$${amountInUSD.toFixed(2)}`;
}
