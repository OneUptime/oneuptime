import Sleep from "Common/Types/Sleep";

/*
 * SPACES THE DAILY USAGE REPORT'S WRITES TO THE PAYMENT PROVIDER.
 *
 * The report used to sleep 100 ms after every plan of every project, whether
 * the plan wrote anything or not: seven sleeps, 0.7 s, for each project with
 * nothing to bill - most of them - and on their own the sleeps capped a run
 * at about 2,000 projects (#12340). What the pacing is for is the payment
 * provider's rate limit on writes, so only a write waits now. Each one starts
 * at least `minIntervalMs` after the one before it in the same report,
 * whichever of the report's workers makes it, and the first never waits. A
 * report that writes nothing never waits at all.
 *
 * Handed to the plans as their beforeUsageWrite (MeteredPlanReportOptions),
 * so a usage write made for a request - a monitor created or deleted - is
 * never held back by it.
 */
export default class PaymentProviderWritePacer {
  private readonly minIntervalMs: number;

  private readonly now: () => number;

  // When the next write may start, in ms since the epoch.
  private nextWriteAt: number = 0;

  public constructor(data: {
    minIntervalMs: number;
    now?: (() => number) | undefined;
  }) {
    this.minIntervalMs = Math.max(0, data.minIntervalMs);
    this.now =
      data.now ||
      ((): number => {
        return Date.now();
      });
  }

  /*
   * Waits until this write may start. The slot is claimed before the wait,
   * so two workers asking at once never both take it.
   */
  public async beforeWrite(): Promise<void> {
    if (this.minIntervalMs <= 0) {
      return;
    }

    const now: number = this.now();
    const writeAt: number = Math.max(now, this.nextWriteAt);

    this.nextWriteAt = writeAt + this.minIntervalMs;

    if (writeAt > now) {
      await Sleep.sleep(writeAt - now);
    }
  }
}
