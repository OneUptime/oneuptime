/*
 * THE SCREENSHOT BYTES ONE SYNTHETIC CHECK KEEPS (#12310).
 *
 * A check runs its script in every browser and at every screen size its
 * monitor names, and each run could keep 20 screenshots and 50 MB of them.
 * They travel inline in the check's result, base64-encoded (a third
 * larger), through the probe's memory, OneUptime's ingest and its queue: a
 * check of two browsers and three screen sizes could carry 400 MB, which
 * OneUptime refused (it takes 50 MiB from a probe) after the probe had held
 * all of it.
 *
 * So a check keeps at most `bytes` of screenshots, over all its runs
 * (PROBE_SYNTHETIC_MONITOR_MAX_SCREENSHOT_BYTES_PER_CHECK). A run is given,
 * before it starts, its screen sizes' equal share of what the check has left
 * among the browser and screen size combinations still to run; the worker
 * splits it among the run's screen sizes the same way. What a run does not
 * use is left to the runs after it. An attempt run again (Retry Count On
 * Error) gives back what it kept: only the attempt the check reports keeps
 * its screenshots.
 *
 * A run never keeps more than it was given, so what the check holds never
 * passes `bytes`.
 */
export default class CheckScreenshotBudget {
  private bytesLeft: number;
  private combinationsLeft: number;

  public constructor(data: { bytes: number; combinations: number }) {
    this.bytesLeft = Math.max(0, Math.floor(data.bytes));
    this.combinationsLeft = Math.max(0, data.combinations);
  }

  // What a run of `combinations` browser and screen size combinations may keep.
  public getAllowance(combinations: number): number {
    if (combinations < 1 || this.combinationsLeft < 1) {
      return 0;
    }

    return Math.floor(
      (this.bytesLeft * Math.min(combinations, this.combinationsLeft)) /
        this.combinationsLeft,
    );
  }

  // A run is done: its combinations kept `bytes` of screenshots between them.
  public take(data: { bytes: number; combinations: number }): void {
    this.bytesLeft = Math.max(0, this.bytesLeft - data.bytes);
    this.combinationsLeft = Math.max(
      0,
      this.combinationsLeft - data.combinations,
    );
  }

  /*
   * A combination runs again: what its attempt kept, `bytes`, is no longer
   * the check's.
   */
  public giveBack(bytes: number): void {
    this.bytesLeft += bytes;
    this.combinationsLeft += 1;
  }

  public getBytesLeft(): number {
    return this.bytesLeft;
  }

  public getCombinationsLeft(): number {
    return this.combinationsLeft;
  }
}
